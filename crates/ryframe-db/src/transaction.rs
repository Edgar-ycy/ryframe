use crate::DbResultExt;
use ryframe_kernel::AppResult;
use sea_orm::{DatabaseConnection, DatabaseTransaction, TransactionTrait};

/// 用异步闭包在同一事务内执行数据库操作。
///
/// 使用 `async |tx|`，让闭包可以在等待数据库响应时继续借用事务。
///
/// ```no_run
/// use ryframe_db::{DbResultExt, transaction::Transaction};
/// use ryframe_kernel::AppResult;
/// use sea_orm::{ConnectionTrait, DatabaseConnection, DatabaseTransaction, Statement};
///
/// async fn query(tx: &DatabaseTransaction) -> AppResult<()> {
///     let statement = Statement::from_string(tx.get_database_backend(), "SELECT 1");
///     let _row = tx.query_one_raw(statement).await.db_context("查询失败")?;
///     Ok(())
/// }
///
/// async fn check(db: &DatabaseConnection) -> AppResult<()> {
///     let operation = Transaction::run(db, async |tx| query(tx).await);
/// #   fn assert_send(_: &impl Send) {}
/// #   assert_send(&operation);
///     operation.await
/// }
/// # fn named(tx: &DatabaseTransaction) -> std::pin::Pin<Box<dyn Future<Output = AppResult<()>> + '_>> {
/// #     Box::pin(query(tx))
/// # }
/// # async fn check_named(db: &DatabaseConnection) -> AppResult<()> {
/// #     Transaction::run(db, named).await
/// # }
/// ```
pub struct Transaction;

impl Transaction {
    /// 操作成功时提交，失败时回滚并保留原始业务错误。
    pub async fn run<F>(db: &DatabaseConnection, f: F) -> AppResult<()>
    where
        F: AsyncFnOnce(&DatabaseTransaction) -> AppResult<()>,
    {
        let tx = db.begin().await.db_context("开启事务失败")?;

        match f(&tx).await {
            Ok(()) => tx.commit().await.db_context("提交事务失败"),
            Err(err) => {
                // rollback 失败不覆盖原始错误
                if let Err(e) = tx.rollback().await {
                    log::error!("回滚事务失败: {}", e);
                }
                Err(err)
            }
        }
    }
}
