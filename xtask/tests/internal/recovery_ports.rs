//! 测试只预约独立回环端口，并在正式检查之前确认同一端口已释放。
use std::{
    net::TcpListener,
    time::{Duration, Instant},
};

fn busy(error: &std::io::Error) -> bool {
    error.kind() == std::io::ErrorKind::AddrInUse
        || (cfg!(windows) && error.raw_os_error() == Some(10013))
}

pub(crate) fn reserve() -> TcpListener {
    use std::sync::atomic::{AtomicUsize, Ordering};

    // 避开 CI 上由 bind(0) 和出站连接共用的临时端口池。同一测试进程不重复分配。
    static NEXT: AtomicUsize = AtomicUsize::new(20_000);
    loop {
        let port = NEXT.fetch_add(1, Ordering::Relaxed);
        assert!(port < 30_000, "观察夹具端口已耗尽");
        match TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, u16::try_from(port).unwrap())) {
            Ok(listener) => return listener,
            Err(error) if busy(&error) => continue,
            Err(error) => panic!("无法预约观察夹具端口 {port}：{error}"),
        }
    }
}

pub(crate) fn release(listener: TcpListener) {
    let addr = listener.local_addr().unwrap();
    drop(listener);
    // 并发创建子进程时系统可能尚未释放最后一个句柄。只等待原地址，不重放业务调用。
    let deadline = Instant::now() + Duration::from_secs(2);
    loop {
        match TcpListener::bind(addr) {
            Ok(_) => return,
            Err(e) if busy(&e) && Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(10))
            }
            Err(e) => panic!("释放夹具端口 {addr} 失败：{e}"),
        }
    }
}
