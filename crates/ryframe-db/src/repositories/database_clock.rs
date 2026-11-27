use crate::DbResultExt;
use chrono::{DateTime, Utc};
use ryframe_kernel::{AppError, AppResult};
use sea_orm::{ConnectionTrait, Statement};
use time::{OffsetDateTime, PrimitiveDateTime};

/// 从指定连接或事务读取数据库 UTC 时钟，保留微秒精度。
pub async fn utc_now_time<C>(database: &C) -> AppResult<OffsetDateTime>
where
    C: ConnectionTrait + ?Sized,
{
    let row = database
        .query_one_raw(Statement::from_string(
            database.get_database_backend(),
            "SELECT UTC_TIMESTAMP(6) AS db_now".to_owned(),
        ))
        .await
        .db()?
        .ok_or_else(|| AppError::Database("数据库时钟查询没有返回记录".into()))?;
    let value: PrimitiveDateTime = row.try_get("", "db_now").db()?;
    Ok(value.assume_utc())
}

pub(crate) fn utc_time_from_chrono(
    instant: DateTime<Utc>,
) -> Result<OffsetDateTime, time::error::ComponentRange> {
    ryframe_application::ports::utc_timestamp::from_chrono(instant)
}
