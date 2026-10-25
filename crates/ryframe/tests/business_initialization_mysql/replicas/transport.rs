use ryframe_config::DbConnection;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use tokio::{
    net::{TcpListener, TcpStream},
    sync::oneshot,
    task::{JoinHandle, JoinSet},
};

/// 仅转发已绑定 MySQL 的回环字节流；不解析命令、凭据或 TLS。
pub(super) struct Proxy {
    address: SocketAddr,
    upstream: (String, u16),
    running: Option<Running>,
}

struct Running {
    stop: oneshot::Sender<()>,
    task: JoinHandle<Result<(), String>>,
}

impl Proxy {
    pub(super) async fn start(original: &DbConnection) -> Result<Self, String> {
        let ip = match original.host.as_str() {
            "localhost" | "127.0.0.1" => IpAddr::V4(Ipv4Addr::LOCALHOST),
            "::1" => IpAddr::V6(Ipv6Addr::LOCALHOST),
            _ => return Err("副本故障场景只接受显式回环 MySQL，不改写 TLS 主机名".into()),
        };
        let listener = TcpListener::bind(SocketAddr::new(ip, 0))
            .await
            .map_err(|_| "无法独占本用例 MySQL 代理端口")?;
        let address = listener
            .local_addr()
            .map_err(|_| "无法读取本用例代理地址")?;
        let upstream = (original.host.clone(), original.port);
        let running = Some(spawn(listener, upstream.clone()));
        Ok(Self {
            address,
            upstream,
            running,
        })
    }

    pub(super) fn port(&self) -> u16 {
        self.address.port()
    }

    pub(super) async fn disconnect(&mut self) -> Result<(), String> {
        let running = self.running.take().ok_or("本用例代理当前未运行")?;
        let _ = running.stop.send(());
        running.task.await.map_err(|_| "本用例代理退出任务异常")?
    }

    pub(super) async fn restore(&mut self) -> Result<(), String> {
        if self.running.is_some() {
            return Err("拒绝重复启动本用例代理".into());
        }
        let listener = TcpListener::bind(self.address)
            .await
            .map_err(|_| "原代理端口无法重新独占；不换端口或配置，保留现场")?;
        self.running = Some(spawn(listener, self.upstream.clone()));
        Ok(())
    }

    pub(super) async fn close(&mut self) -> Result<(), String> {
        if self.running.is_some() {
            self.disconnect().await
        } else {
            Ok(())
        }
    }
}

impl Drop for Proxy {
    fn drop(&mut self) {
        if let Some(running) = self.running.take() {
            let _ = running.stop.send(());
            running.task.abort();
        }
    }
}

fn spawn(listener: TcpListener, upstream: (String, u16)) -> Running {
    let (stop, mut stopped) = oneshot::channel();
    let task = tokio::spawn(async move {
        let mut connections = JoinSet::new();
        let result = loop {
            tokio::select! {
                biased;
                _ = &mut stopped => break Ok(()),
                accepted = listener.accept() => {
                    let (mut inbound, peer) = match accepted {
                        Ok(value) => value,
                        Err(_) => break Err("本用例 MySQL 代理 accept 失败".into()),
                    };
                    if !peer.ip().is_loopback() { break Err("本用例代理拒绝非回环连接".into()); }
                    let upstream = upstream.clone();
                    connections.spawn(async move {
                        // 不让代理额外的 Nagle 等待改变生产探测的两秒预算。
                        inbound.set_nodelay(true)?;
                        let mut outbound = TcpStream::connect((upstream.0.as_str(), upstream.1)).await?;
                        if !outbound.peer_addr()?.ip().is_loopback() {
                            return Err(std::io::Error::new(std::io::ErrorKind::PermissionDenied, "本用例代理拒绝非回环上游"));
                        }
                        outbound.set_nodelay(true)?;
                        tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await
                    });
                }
                completed = connections.join_next(), if !connections.is_empty() => {
                    if let Some(Err(_)) = completed { break Err("本用例代理转发任务 panic".into()); }
                    // 普通连接退役的 I/O 结果不模拟数据库错误，业务 SQL 使用真实结果。
                }
            }
        };
        drop(listener);
        connections.abort_all();
        while connections.join_next().await.is_some() {}
        result
    });
    Running { stop, task }
}
