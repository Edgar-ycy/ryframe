//! 用原生产者和双像复核候选待发布或已封口的业务证据。
use std::{collections::BTreeMap, path::Path};

use serde_json::{Value, json};

use crate::{
    Result,
    recovery::clone::native::{export::transport::Transport, json as document, resources::common},
};

use super::super::super::{
    authorization_versions,
    candidate_direct::{self, Admission},
    candidate_lineage, environment, images, lineage, model, producer,
    ready::policy::receipts::{candidate_pending, candidate_schema, final_check_with, verify_seal},
    resources::candidate_redis,
    session::{
        CandidateBefore, CandidateSession, OBJECT_BYTES, candidate_binding, policy,
        require_initial_image, role_configuration,
    },
    staging,
    warm_effects::MirrorPolicy,
};
use super::super::{Facts, execution_sha, producer_origin, refresh_lease, warm};

pub(in crate::recovery) struct VerifiedCandidateRuntime {
    pub(in crate::recovery) admission: Admission,
    pub(in crate::recovery) authority: Value,
    pub(in crate::recovery) receipt: Value,
    pub(in crate::recovery) after: Value,
    pub(in crate::recovery) selected: Value,
    pub(in crate::recovery) configuration: Value,
}

pub(in crate::recovery::source::evidence) fn verify_pending<T: Transport + Sync>(
    session: &CandidateSession<'_, T>,
    facts: &Facts,
    initial: &CandidateBefore,
    descriptor: &Value,
) -> Result<()> {
    let backend = &session.admission.backend;
    let directory = &session.directory;
    if common::bound_file(backend, descriptor, "候选待封存验证收据")?
        != candidate_pending(directory)?
    {
        return Err("候选待封存验证收据不属于同次验证".into());
    }
    let receipt = common::read_bound(backend, descriptor, "候选待封存验证收据")?;
    candidate_schema(
        &json!({"backend":backend,"directory":directory,"value":receipt}),
        true,
    )?;
    if receipt["source_generation"] != facts.authority
        || receipt["dataset_lineage"] != facts.descriptor
        || receipt["before"] != initial.descriptor
        || receipt["started_at"] != initial.started_at
    {
        return Err("候选来源运行收据未绑定原受管代次、数据和此前像".into());
    }
    let intent = candidate_direct::read_intent(backend, &facts.authority)?;
    candidate_direct::require_live_intent(backend, &intent)?;
    let (tool, sha) = producer_origin(session)?;
    let evidence = Evidence {
        admission: &session.admission,
        directory,
        descriptor,
        receipt: &receipt,
        selected: &session.selected,
        configuration: &session.configuration,
        pending: true,
    };
    let child = facts.producer(session, &tool, &sha);
    evidence.verify(facts, &child, Some(&initial.image["image"]))?;
    session.checkpoint()
}

/// 只读取已原子发布并带正闭口的 v4，保留原协调器和业务生产者来源。
pub(in crate::recovery) fn read_sealed(
    backend: &Path,
    descriptor: &Value,
) -> Result<VerifiedCandidateRuntime> {
    let path = common::bound_file(backend, descriptor, "已封口候选正式运行收据")?;
    let directory = super::receipt_directory(&path)?;
    let receipt = common::read_bound(backend, descriptor, "已封口候选正式运行收据")?;
    candidate_schema(
        &json!({"backend":backend,"directory":directory,"value":receipt}),
        false,
    )?;
    let authority = receipt["source_generation"].clone();
    let generation = directory.parent().ok_or("候选正式运行缺少原代次目录")?;
    if common::bound_file(backend, &authority, "候选运行原控制器意图")?
        != generation.join("candidate-admission.json")
    {
        return Err("候选正式运行未绑定同一代次原控制器意图".into());
    }
    let intent = candidate_direct::read_intent(backend, &authority)?;
    common::validate_process_identity(&intent["controller"])?;
    verify_seal(backend, directory, &receipt, &intent["controller"])?;
    let admission = admission(backend, &intent)?;
    let (configuration, selected) = candidate_binding(&admission)?;
    if intent["api_configuration"] != configuration
        || intent["worker_configuration"] != role_configuration(&admission, "worker_config_dir")?
    {
        return Err("已封口候选角色配置与原会话意图不同".into());
    }
    let evidence = Evidence {
        admission: &admission,
        directory,
        descriptor,
        receipt: &receipt,
        selected: &selected,
        configuration: &configuration,
        pending: false,
    };
    let [before, after] = evidence.verify_sealed(&intent, &authority)?;
    verify_seal(backend, directory, &receipt, &intent["controller"])?;
    common::bound_file(backend, descriptor, "已封口候选正式运行收据")?;
    Ok(VerifiedCandidateRuntime {
        admission,
        authority,
        receipt,
        after,
        selected,
        configuration,
    })
}

fn admission(backend: &Path, intent: &Value) -> Result<Admission> {
    let value = &intent["admission"];
    let admission = Admission::read(candidate_direct::Inputs {
        backend,
        registration: &value["registration"],
        initialized: &value["initialized"],
        initialized_files: &value["initialized_files"],
        dataset_producer: &value["dataset_producer"],
    })?;
    if admission.summary()? != *value
        || intent["private_environment"] != admission.initialized.environment
    {
        return Err("已封口候选的原准入或私有环境与当前受管登记不同".into());
    }
    staging::validate_source(&intent["coordinator_source"])?;
    Ok(admission)
}

struct Evidence<'a> {
    admission: &'a Admission,
    directory: &'a Path,
    descriptor: &'a Value,
    receipt: &'a Value,
    selected: &'a Value,
    configuration: &'a Value,
    pending: bool,
}

impl Evidence<'_> {
    fn verify_sealed(&self, intent: &Value, authority: &Value) -> Result<[Value; 2]> {
        let backend = &self.admission.backend;
        let receipt = self.receipt;
        let lineage = common::read_bound(backend, &receipt["dataset_lineage"], "已封口候选原血缘")?;
        let facts = Facts::from_parts(
            self.admission,
            authority,
            &receipt["dataset_lineage"],
            lineage,
        );
        let tool = super::published_tool(backend, self.directory, &receipt["producer"]["intent"])?;
        let execution_sha = execution_sha(self.admission)?;
        let private = common::read_bound(
            backend,
            &intent["private_environment"],
            "已封口候选私有运行环境",
        )?;
        document::exact(&private, &["environment"], "已封口候选私有运行环境")?;
        let environment = environment::configured(&serde_json::from_value::<BTreeMap<_, _>>(
            private["environment"].clone(),
        )?)?;
        let child = producer::Inputs {
            backend,
            execution: &self.admission.runtime.execution,
            directory: self.directory,
            start: authority,
            lineage: &facts.descriptor,
            environment: &environment,
            tool: &tool,
            coordinator: &intent["coordinator_source"],
            execution_sha: &execution_sha,
            historical: true,
        };
        self.verify(&facts, &child, None)
    }

    fn verify(
        &self,
        facts: &Facts,
        child: &producer::Inputs<'_>,
        expected_before: Option<&Value>,
    ) -> Result<[Value; 2]> {
        let backend = &self.admission.backend;
        let receipt = self.receipt;
        let [before, after] = self.images(facts)?;
        let lineage = common::read_bound(backend, &facts.descriptor, "候选原血缘")?;
        if lineage
            != candidate_lineage::derive(
                self.admission,
                &facts.authority,
                &receipt["before"],
                &before,
            )?
            || lineage != facts.lineage
        {
            return Err("候选原血缘与原数据及完整前像不符".into());
        }
        let tenants = lineage::candidate_tenants(
            &self.admission.dataset.plan.value,
            &self.admission.dataset.dataset.value,
            &before,
        )?;
        require_initial_image(self.admission, &before["image"], &tenants)?;
        let child = child.verify()?;
        let node = model::result_with_sessions(
            &json!({"value":child["stdout"],"lineage":lineage,
            "start":facts.authority,"lineage_descriptor":facts.descriptor}),
            true,
        )?;
        self.check_audits(facts, &lineage, &node, [&before, &after], expected_before)?;
        Ok([before, after])
    }

    fn check_audits(
        &self,
        facts: &Facts,
        lineage: &Value,
        node: &Value,
        [before, after]: [&Value; 2],
        expected_before: Option<&Value>,
    ) -> Result<()> {
        let backend = &self.admission.backend;
        let directory = self.directory;
        let receipt = self.receipt;
        policy(
            "login-stored",
            json!({"backend":backend,"directory":directory,"descriptor":receipt["login_audit"],
            "lineage":lineage,"subjects":node["subjects"],"started_at":receipt["started_at"]}),
        )?;
        let expiry = document::read(&directory.join("audit/dataset-redis-expiry.json"))?;
        candidate_redis::verify_settlement(
            &expiry,
            &self.admission.runtime.execution,
            &self.admission.dataset,
            &before["image"]["storage"]["redis"],
        )?;
        let cleanup = &receipt["cache_cleanup"];
        if common::bound_file(backend, cleanup, "候选 Redis 自然过期证据")?
            != directory.join("cache-cleanup.json")
        {
            return Err("候选 Redis 证据不属于同代验证".into());
        }
        let observation = common::read_bound(backend, cleanup, "候选 Redis 自然过期证据")?;
        let control = authorization_versions::read_candidate(
            backend,
            &directory.join("audit"),
            &facts.model,
            &receipt["before"],
            &observation["authorization_versions"],
        )?;
        let mirrors = control.candidate_mirrors(
            &warm::namespace(&facts.model)?,
            &node["subjects"],
            &before["image"]["redis"],
        )?;
        warm::validate_candidate(
            &observation,
            &facts.authority,
            &receipt["before"],
            &before["image"],
            &facts.model,
            node,
            &mirrors,
        )?;
        let effects = warm::effects_with_policy(
            backend,
            &before["image"],
            &after["image"],
            node,
            &receipt["producer"],
            &observation,
            MirrorPolicy::Candidate {
                mirrors: &mirrors,
                lease_seconds: refresh_lease(
                    &self.admission.runtime.execution,
                    self.configuration,
                )?,
            },
        )?;
        final_check_with(
            &json!({"backend":backend,"directory":directory,"descriptor":self.descriptor,
            "receipt":receipt,"before":before["image"],"expected_before":expected_before.unwrap_or(&before["image"]),
            "effects":effects,"cleanup":observation,"recovered":false}),
            self.pending,
        )?;
        Ok(())
    }

    fn images(&self, facts: &Facts) -> Result<[Value; 2]> {
        let backend = &self.admission.backend;
        let directory = self.directory;
        let generation = directory.parent().ok_or("候选来源验证缺少代次目录")?;
        if common::bound_file(backend, &facts.descriptor, "候选原血缘")?
            != generation.join("dataset-lineage.json")
        {
            return Err("候选血缘不属于同一代次".into());
        }
        let origin = images::Authority::Candidate {
            admission: &facts.authority,
            max_object_bytes: OBJECT_BYTES,
        };
        let mut verified = Vec::new();
        for phase in ["before", "after"] {
            if common::bound_file(backend, &self.receipt[phase], "候选完整像")?
                != directory.join(phase).join("image.json")
            {
                return Err("候选前后像不属于同一验证代次".into());
            }
            verified.push(images::verify_authority(
                backend,
                &self.receipt[phase],
                self.selected,
                origin,
            )?);
        }
        verified.try_into().map_err(|_| "候选前后像不是两项".into())
    }
}
