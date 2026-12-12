//! 每条可见的 SQL 或 S3 操作前后复核同一 STOP、锁和活动存储。
use std::path::PathBuf;

use serde_json::Value;

use crate::{
    Result,
    recovery::clone::native::s3::{Operation, Request},
};

use super::super::{
    input::Context,
    transport::{CommandOutput, CommandSpec, CommandTimeout, StderrDigest, Transport},
};

pub(super) struct ReadOnly<'a, T> {
    pub(super) checkpoint: &'a dyn Fn() -> Result<()>,
    inner: &'a T,
    mysql: PathBuf,
    dump: PathBuf,
    migrate: PathBuf,
    tenant_data: PathBuf,
    config: String,
}

impl<'a, T: Transport> ReadOnly<'a, T> {
    pub(super) fn from_context(
        context: &Context,
        inner: &'a T,
        checkpoint: &'a dyn Fn() -> Result<()>,
    ) -> Result<Self> {
        Ok(Self {
            inner,
            checkpoint,
            mysql: context.tool("mysql")?,
            dump: context.tool("mysqldump")?,
            migrate: context.maintenance_executable("migrate")?,
            tenant_data: context.maintenance_executable("tenant-data")?,
            config: crate::recovery::clone::native::json::text(
                &context.source()["s3"]["configuration"]["directory"],
                "候选原配置目录",
            )?
            .to_owned(),
        })
    }

    fn command(&self, spec: &CommandSpec) -> Result<()> {
        let args = &spec.args;
        let read = if spec.program == self.mysql {
            args.iter()
                .filter(|part| part.starts_with("--execute"))
                .count()
                == 1
                && args.last().is_some_and(|sql| {
                    sql.starts_with("SELECT ") && sql.trim_end_matches(';').find(';').is_none()
                })
                && args
                    .get(args.len().saturating_sub(2))
                    .is_some_and(|value| value == "--execute")
        } else if spec.program == self.dump {
            [
                "--no-create-info",
                "--skip-triggers",
                "--skip-lock-tables",
                "--skip-add-locks",
            ]
            .into_iter()
            .all(|flag| args.iter().any(|arg| arg == flag))
        } else if args.first().is_some_and(|arg| arg == "--config-dir")
            && args.get(1) == Some(&self.config)
        {
            matches!(
                (
                    spec.program == self.migrate,
                    spec.program == self.tenant_data,
                    args.get(2).map(String::as_str),
                    args.get(3).map(String::as_str),
                ),
                (true, false, Some("control" | "tenant-data"), Some("verify"))
                    | (
                        false,
                        true,
                        Some("backup-inventory" | "target-inventory"),
                        _
                    )
            )
        } else {
            false
        };
        if !read || spec.stdin.is_some() {
            return Err("正式首次导出只允许已绑定工具的可核验只读操作".into());
        }
        Ok(())
    }
}

fn checked<T>(checkpoint: &dyn Fn() -> Result<()>, body: impl FnOnce() -> Result<T>) -> Result<T> {
    checkpoint()?;
    let result = body();
    let (result, ()) = CommandTimeout::preserve(result, checkpoint())?;
    result
}

impl<T: Transport> Transport for ReadOnly<'_, T> {
    fn run(&self, spec: CommandSpec) -> Result<CommandOutput> {
        self.command(&spec)?;
        checked(self.checkpoint, || self.inner.run(spec))
    }

    fn run_mysql_verification(&self, spec: CommandSpec) -> Result<(CommandOutput, StderrDigest)> {
        self.command(&spec)?;
        checked(self.checkpoint, || self.inner.run_mysql_verification(spec))
    }

    fn s3(&self, request: Request) -> Result<Value> {
        require_read(&request.operation)?;
        checked(self.checkpoint, || self.inner.s3(request))
    }

    fn run_private(&self, _: CommandSpec) -> Result<CommandOutput> {
        Err("正式首次导出远端只能读取，拒绝私有 SQL 写入入口".into())
    }
}

fn require_read(operation: &Operation) -> Result<()> {
    match operation {
        Operation::CreateBucket => Err("正式首次导出不允许创建或改变对象桶".into()),
        Operation::HeadBucket
        | Operation::Versioning
        | Operation::List { .. }
        | Operation::Head { .. }
        | Operation::Get { .. } => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    #[test]
    fn candidate_export_transport_rejects_writes_and_checks_failed_read() -> Result<()> {
        let calls = Cell::new(0);
        let gate = || {
            calls.set(calls.get() + 1);
            Ok(())
        };
        require_read(&Operation::HeadBucket)?;
        assert!(require_read(&Operation::CreateBucket).is_err());
        let result = checked::<()>(&gate, || Err("未知读取结果".into()));
        assert!(result.is_err());
        assert_eq!(calls.get(), 2);
        Ok(())
    }
}
