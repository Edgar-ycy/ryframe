//! 只查询固定端口的原生 TCP 监听记录，不连接或控制其所有者。
use std::{fmt, net::IpAddr};

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Listener {
    #[serde(rename = "LocalAddress")]
    pub(crate) address: String,
    #[serde(rename = "LocalPort")]
    port: u16,
    #[serde(rename = "OwningProcess")]
    pub(crate) owner: u32,
    #[serde(rename = "State")]
    state: u8,
}

#[derive(Debug)]
pub(crate) enum QueryError {
    Connection,
    Query,
    InvalidRow,
}

impl fmt::Display for QueryError {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str(match self {
            Self::Connection => "Windows TCP 监听 CIM 连接失败",
            Self::Query => "Windows TCP 监听 CIM 查询失败",
            Self::InvalidRow => "Windows TCP 监听 CIM 返回不符合固定查询的记录",
        })
    }
}

impl std::error::Error for QueryError {}

pub(crate) fn listeners(port: u16) -> Result<Vec<Listener>, QueryError> {
    let connection = wmi::WMIConnection::with_namespace_path("ROOT\\StandardCimv2")
        .map_err(|_| QueryError::Connection)?;
    let rows: Vec<Listener> = connection.raw_query(format!(
        "SELECT LocalAddress,LocalPort,OwningProcess,State FROM MSFT_NetTCPConnection WHERE LocalPort={port} AND State=2"))
        .map_err(|_| QueryError::Query)?;
    if rows
        .iter()
        .any(|row| row.port != port || row.state != 2 || row.address.parse::<IpAddr>().is_err())
    {
        return Err(QueryError::InvalidRow);
    }
    Ok(rows)
}
