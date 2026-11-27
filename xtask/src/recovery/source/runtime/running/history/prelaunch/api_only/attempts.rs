use super::{
    FINGERPRINT, HEAD, OBSERVATION, PREVIOUS, PRIOR_SHA, Path, RECOVER, RECOVERY, Result, Value,
    applies, bound, common, digest, document, failed, interrupted_close_applies, json, missing,
    read_controller, revalidated, validate_external_existing_file,
};

pub(super) const OBSERVATION_RETRY: u64 = 92;
pub(super) const OBSERVATION_STARTED: &str = "2026-11-27T13:49:11.253598+00:00";
pub(super) const OBSERVATION_FINISHED: &str = "2026-11-27T14:04:44.507259+00:00";
const OBSERVATION_RUNNING_SHA: &str =
    "3bfb3f6ec0c5a143c8fefe647e011155316256d3ea6c1c477d77c821485e6e94";
const OBSERVATION_FAILED_SHA: &str =
    "c56a546222101eafe8dd7f06e14cd3559398544683ac1839b220b803d9364880";
const OBSERVATION_CONTROLLER_SHA: &str =
    "ebe9d0951d64357d4b0a9cb7dadf08e6eef138f9b49830b5c4fa5cb985d6b208";
const OBSERVATION_FAILURE_SHA: &str =
    "08795a45315e0a04c3143cf37d13dca91240e89f2b68cebbeaa48293a0a41fda";
const OBSERVATION_EXECUTABLE_SHA: &str =
    "910bfc80923eeaf3f8e7fa4661eaf9f7681c05a01cba02f23bea58a736cd8a29";
const OBSERVATION_OUTPUTS: &[&str] = &["results/0091.json", "seed-runtime/attempt-0091", "g0091"];

pub(super) fn failed_observation_applies(row: &Value) -> bool {
    row["number"] == OBSERVATION
        && row["started_at"] == OBSERVATION_STARTED
        && row["finished_at"] == OBSERVATION_FINISHED
        && row["sources"]["snapshot"]["head"] == HEAD
        && row["sources"]["worktree_fingerprint"] == FINGERPRINT
        && failed(row, RECOVER, "StageError").is_ok()
}

pub(super) fn observation_follows(number: u64, row: &Value) -> bool {
    match number {
        OBSERVATION => interrupted_close_applies(row),
        OBSERVATION_RETRY => failed_observation_applies(row),
        _ => false,
    }
}

pub(super) fn adjacent<'a>(
    prefix: &'a [Value],
    number: u64,
    archive: &Value,
) -> Result<(&'a Value, &'a Value, &'a [Value])> {
    let verified = match (number, prefix) {
        (RECOVERY, [.., prior, start]) => Some((prior, start, &[][..])),
        (OBSERVATION, [.., prior, start, interrupted])
            if observation_follows(number, interrupted) =>
        {
            Some((prior, start, &prefix[prefix.len() - 1..]))
        }
        (OBSERVATION_RETRY, [.., prior, start, interrupted, observed])
            if observation_follows(OBSERVATION, interrupted)
                && observation_follows(number, observed) =>
        {
            Some((prior, start, &prefix[prefix.len() - 2..]))
        }
        _ => None,
    };
    let (prior, start, failures) =
        verified.ok_or("原 API 收口缺少相邻的完整封存、失败启动或已中断观察")?;
    if !applies(start)
        || prior["number"] != PREVIOUS
        || prior["stage"] != "seed-runtime"
        || prior["mode"] != RECOVER
        || prior["status"] != "passed"
        || !prior["error_type"].is_null()
        || prior["result"]["sha256"] != PRIOR_SHA
        || prior["sources"] != start["sources"]
        || failures
            .iter()
            .any(|row| row["sources"] != start["sources"])
        || archive["recovery"] != *prior
        || archive["records"].as_array().and_then(|rows| rows.last()) != Some(prior)
        || archive["receipt"]["status"] != revalidated::STATUS
    {
        return Err("原 API 收口只能单次接续第 88 次封存及第 89 次已审计失败".into());
    }
    Ok((prior, start, failures))
}

pub(super) fn read_failed_observation(backend: &Path, run: &Path, row: &Value) -> Result<Value> {
    let terminal = digest::plan_hash(row)?;
    if !failed_observation_applies(row) || terminal != OBSERVATION_FAILED_SHA {
        return Err("第 91 次原观察失败终态不同".into());
    }
    require_no_observation_output(backend, run)?;
    let (controller, owner) = read_controller(run, row)?;
    if controller["sha256"] != OBSERVATION_CONTROLLER_SHA
        || common::read_bound(backend, &controller, "第 91 次原观察控制器")?["attempt_sha256"]
            != OBSERVATION_RUNNING_SHA
    {
        return Err("第 91 次原观察控制器或 running 记录不同".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    let failure = bound(
        backend,
        &run.join("failure-0091.json"),
        OBSERVATION_FAILURE_SHA,
    )?;
    let expected = json!({"format_version":2,"kind":"devex-stage-failure","attempt":OBSERVATION,
        "stage":"seed-runtime","mode":RECOVER,"operation_id":"clone.seed-runtime.source-generation-recover",
        "error_type":"StageError","controller":controller});
    if common::read_bound(backend, &failure, "第 91 次原观察失败")? != expected {
        return Err("第 91 次原观察失败未绑定同一控制器".into());
    }
    let executable_path = Path::new(document::text(
        &owner["identity"]["executable"],
        "第 91 次原观察冻结控制器",
    )?);
    validate_external_existing_file(executable_path)?;
    let executable = common::binding(executable_path)?;
    if executable["sha256"] != OBSERVATION_EXECUTABLE_SHA || executable["bytes"] != 76_045_824 {
        return Err("第 91 次原观察冻结控制器字节不同".into());
    }
    common::require_recorded_stopped(&owner["identity"])?;
    common::bound_file(backend, &controller, "第 91 次原观察控制器")?;
    common::bound_file(backend, &failure, "第 91 次原观察失败")?;
    if common::binding(executable_path)? != executable {
        return Err("第 91 次原观察冻结控制器在核对期间变化".into());
    }
    require_no_observation_output(backend, run)?;
    Ok(
        json!({"attempt":terminal,"running_attempt":OBSERVATION_RUNNING_SHA,
        "source":row["sources"],"controller":controller,"executable":executable,"failure":failure,
        "outputs_absent":OBSERVATION_OUTPUTS}),
    )
}

fn require_no_observation_output(backend: &Path, run: &Path) -> Result<()> {
    for path in OBSERVATION_OUTPUTS {
        missing(backend, &run.join(path))?;
    }
    Ok(())
}
