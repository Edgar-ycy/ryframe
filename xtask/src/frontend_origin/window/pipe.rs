//! Windows 本机浏览器核验。一个窗口持有同一实例，每个连接只处理一问一答。
use std::{io::ErrorKind, time::Duration};

use tokio::{
    io::{AsyncReadExt, AsyncWriteExt},
    net::windows::named_pipe::{NamedPipeServer, ServerOptions},
    sync::oneshot,
    time::timeout,
};
use uuid::Uuid;

use crate::Result;

const LIMIT: usize = 4096;
const DEADLINE: Duration = Duration::from_secs(10);
const INVALID: &str = "浏览器管道需要一行有效 JSON";

fn name(attempt: Uuid) -> String {
    format!(r"\\.\pipe\ryframe-restore-{}", attempt.hyphenated())
}

pub(super) fn serve(
    attempt: Uuid,
    ready: impl FnOnce() -> Result<()>,
    mut stop: oneshot::Receiver<bool>,
    mut respond: impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<()> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_io()
        .enable_time()
        .build()
        .map_err(|_| "浏览器管道运行时创建失败")?;
    let mut pipe = runtime.block_on(async {
        ServerOptions::new()
            .first_pipe_instance(true)
            .max_instances(1)
            .reject_remote_clients(true)
            .create(name(attempt))
            .map_err(|_| "浏览器本机管道未取得独占实例")
    })?;
    ready().map_err(|_| "浏览器管道就绪通知失败")?;
    let mut reused = false;
    loop {
        let mut frame = [0; LIMIT];
        let len = runtime.block_on(async {
            tokio::select! {
                biased;
                signal = &mut stop => return match signal {
                    Ok(true) => Ok::<_,Box<dyn std::error::Error>>(None),
                    Ok(false) => Err("浏览器管道异常停止".into()),
                    Err(_) => Err("浏览器管道控制端失联".into()),
                },
                result = pipe.connect() => result.map_err(|_| "浏览器管道连接失败")?,
            }
            // 接受连接后不再对 stop 做竞争选择，避免在请求或响应中途撤销。
            let len = timeout(DEADLINE, request(&mut pipe, &mut frame, reused))
                .await
                .map_err(|_| "浏览器管道读取超时")??;
            Ok(Some(len))
        })?;
        let Some(len) = len else {
            return Ok(());
        };
        // 核验器可自行使用运行时；不得嵌套 Tokio，也不能换线程丢失已持有的原件。
        let response = respond(&frame[..len]).map_err(|error| {
            if error.is::<super::BindingStage>() {
                error
            } else {
                Box::<dyn std::error::Error>::from("浏览器管道请求处理失败")
            }
        })?;
        runtime.block_on(async {
            timeout(DEADLINE, reply(&mut pipe, response))
                .await
                .map_err(|_| "浏览器管道应答超时")?
        })?;
        pipe.disconnect().map_err(|_| "浏览器管道断开失败")?;
        reused = true;
    }
}

fn payload(bytes: &[u8]) -> Result<()> {
    bounded_payload(bytes, LIMIT)
}

fn bounded_payload(bytes: &[u8], limit: usize) -> Result<()> {
    if bytes.is_empty()
        || bytes.len() >= limit
        || bytes.iter().any(|&byte| matches!(byte, b'\r' | b'\n' | 0))
    {
        return Err(INVALID.into());
    }
    serde_json::from_slice::<serde_json::Value>(bytes).map_err(|_| INVALID)?;
    Ok(())
}

async fn request(
    pipe: &mut NamedPipeServer,
    frame: &mut [u8; LIMIT],
    mut reused: bool,
) -> Result<usize> {
    let mut used = 0;
    while used < LIMIT {
        let count = pipe
            .read(&mut frame[used..])
            .await
            .map_err(|_| "浏览器管道读取失败")?;
        // Mio 返回上一端关闭的 EOF 时会再预读。仅复用连接首读可消耗这一次残留，
        // 不重置总超时，不重连，当前客户端真正断开仍会读到 EOF 并失败。
        if count == 0 && reused {
            reused = false;
            continue;
        }
        reused = false;
        if count == 0 {
            return Err("浏览器管道请求未完成即断开".into());
        }
        let end = used + count;
        let chunk = &frame[used..end];
        if chunk.contains(&b'\n') {
            if frame[end - 1] != b'\n' {
                return Err(INVALID.into());
            }
            payload(&frame[..end - 1])?;
            return Ok(end - 1);
        }
        used = end;
    }
    Err("浏览器管道请求超长".into())
}

async fn reply(pipe: &mut NamedPipeServer, mut bytes: Vec<u8>) -> Result<()> {
    // 限制原始结果的同时允许外层 JSON 对引号、反斜杠转义并带上认证字段。
    bounded_payload(&bytes, 2 * 1024 * 1024 + LIMIT)?;
    // 对端等待应答期间必须保持连接且不再发送第二帧。
    let mut extra = [0; 1];
    match pipe.try_read(&mut extra) {
        Err(error) if error.kind() == ErrorKind::WouldBlock => {}
        Ok(0) => return Err("浏览器管道应答前断开".into()),
        Ok(_) => return Err(INVALID.into()),
        Err(_) => return Err("浏览器管道连接核对失败".into()),
    }
    bytes.push(b'\n');
    pipe.write_all(&bytes)
        .await
        .map_err(|_| "浏览器管道应答失败")?;
    // Tokio 的 flush 不等待客户端消费。收到 LF 后客户端主动关闭，再复用原实例。
    match pipe.read(&mut extra).await {
        Ok(0) => Ok(()),
        Ok(_) => Err(INVALID.into()),
        Err(_) => Err("浏览器管道收尾失败".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::{
        net::windows::named_pipe::{ClientOptions, NamedPipeClient},
        task::JoinHandle,
    };

    struct Running {
        attempt: Uuid,
        stop: oneshot::Sender<bool>,
        done: JoinHandle<std::result::Result<(), String>>,
    }

    async fn start(respond: impl FnMut(&[u8]) -> Result<Vec<u8>> + Send + 'static) -> Running {
        let attempt = Uuid::new_v4();
        let (send, ready) = oneshot::channel();
        let (stop, receive) = oneshot::channel();
        let done = tokio::task::spawn_blocking(move || {
            serve(
                attempt,
                || send.send(()).map_err(|_| "ready".into()),
                receive,
                respond,
            )
            .map_err(|error| error.to_string())
        });
        timeout(DEADLINE, ready).await.unwrap().unwrap();
        Running {
            attempt,
            stop,
            done,
        }
    }

    async fn connect(attempt: Uuid) -> NamedPipeClient {
        timeout(DEADLINE, async {
            loop {
                match ClientOptions::new().open(name(attempt)) {
                    Ok(client) => break client,
                    // 前一客户端的关闭事件可能仍在传递，尚未开始新一轮监听。
                    Err(e) if e.raw_os_error() == Some(231) => {
                        tokio::time::sleep(Duration::from_millis(5)).await;
                    }
                    Err(e) => panic!("{e}"),
                }
            }
        })
        .await
        .unwrap()
    }

    async fn finish(
        done: JoinHandle<std::result::Result<(), String>>,
    ) -> std::result::Result<(), String> {
        timeout(DEADLINE + Duration::from_secs(2), done)
            .await
            .unwrap()
            .unwrap()
    }

    #[tokio::test]
    async fn single_local_instance_round_trips_two_frames_and_finishes_accepted_work() {
        let Running {
            attempt,
            stop,
            done,
        } = start(|request| Ok(request.to_vec())).await;
        assert!(
            ServerOptions::new()
                .max_instances(1)
                .create(name(attempt))
                .is_err()
        );
        let other = tokio::task::spawn_blocking(move || {
            let (_tx, rx) = oneshot::channel();
            serve(attempt, || panic!("不应就绪"), rx, |_| unreachable!()).is_err()
        });
        assert!(other.await.unwrap());
        let mut first = connect(attempt).await;
        first.write_all(b"{").await.unwrap();
        first.write_all(b"}\n").await.unwrap();
        let mut reply = [0; 3];
        timeout(DEADLINE, first.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(&reply, b"{}\n");
        drop(first);
        let mut next = connect(attempt).await;
        let line = format!("\"{}\"\n", "a".repeat(LIMIT - 3));
        next.write_all(line.as_bytes()).await.unwrap();
        let mut response = [0; LIMIT];
        timeout(DEADLINE, next.read_exact(&mut response))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(response.as_slice(), line.as_bytes());
        stop.send(true).unwrap();
        drop(next);
        finish(done).await.unwrap();
    }

    #[tokio::test]
    async fn rejects_oversize_and_early_disconnect_without_processing_a_frame() {
        for line in [vec![b' '; LIMIT], b"{".to_vec()] {
            let running = start(|_| panic!("无效请求进入处理器")).await;
            let mut client = connect(running.attempt).await;
            client.write_all(&line).await.unwrap();
            if line.len() < LIMIT {
                drop(client);
            }
            assert!(finish(running.done).await.is_err());
        }
        let running = start(|_| Ok(b"{}".to_vec())).await;
        let mut first = connect(running.attempt).await;
        first.write_all(b"{}\n").await.unwrap();
        let mut reply = [0; 3];
        timeout(DEADLINE, first.read_exact(&mut reply))
            .await
            .unwrap()
            .unwrap();
        drop(first);
        drop(connect(running.attempt).await);
        assert!(finish(running.done).await.is_err());
    }

    #[tokio::test]
    async fn explicit_stop_only_and_redacted_handler_failure() {
        for signal in [Some(true), Some(false), None] {
            let Running { stop, done, .. } = start(|_| unreachable!()).await;
            if let Some(value) = signal {
                stop.send(value).unwrap();
            } else {
                drop(stop);
            }
            assert_eq!(finish(done).await.is_ok(), signal == Some(true));
        }
        let running = start(|_| Err("private".into())).await;
        let mut client = connect(running.attempt).await;
        client.write_all(b"\"secret\"\n").await.unwrap();
        assert_eq!(
            finish(running.done).await.unwrap_err(),
            "浏览器管道请求处理失败"
        );
    }

    #[test]
    fn frame_bound_and_address_are_exact() {
        let attempt = Uuid::from_u128(0xaabb_ccdd_1234_5678_9123_abcd_efab_cdef);
        assert_eq!(
            name(attempt),
            r"\\.\pipe\ryframe-restore-aabbccdd-1234-5678-9123-abcdefabcdef"
        );
        for bad in ["", "\r{}", "{}\n", "null\0", "xx", "{}{}"] {
            assert!(payload(bad.as_bytes()).is_err());
        }
        assert!(payload(format!("\"{}\"", "a".repeat(LIMIT - 2)).as_bytes()).is_err());
        assert!(payload(b"{}").is_ok());
    }
}
