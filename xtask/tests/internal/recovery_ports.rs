//! 测试只预约独立回环端口，并在正式检查之前确认同一端口已释放。
use std::{
    net::TcpListener,
    time::{Duration, Instant},
};

// Linux 并发派生子进程时，试绑本身也可能被短暂继承。只读观察原回环监听，
// 不再创建第二个监听器；正式入口仍须独立试绑。
#[cfg(target_os = "linux")]
pub(crate) fn wait_for_release(port: u16) {
    let deadline = Instant::now() + Duration::from_secs(2);
    let local = format!(
        "{:08X}:{port:04X}",
        u32::from_ne_bytes(std::net::Ipv4Addr::LOCALHOST.octets())
    );
    loop {
        let sockets = std::fs::read_to_string("/proc/self/net/tcp").unwrap();
        if !is_listening(&sockets, &local) {
            return;
        }
        assert!(Instant::now() < deadline, "夹具回环监听未释放：{port}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[cfg(any(target_os = "linux", test))]
fn is_listening(sockets: &str, local: &str) -> bool {
    sockets.lines().skip(1).any(|line| {
        let mut fields = line.split_ascii_whitespace();
        fields.nth(1) == Some(local) && fields.nth(1) == Some("0A")
    })
}

#[test]
fn release_matches_only_the_reserved_loopback_listener() {
    let local = "0100007F:4E40";
    let others = "sl local_address rem_address st\n 0: 0100007F:4E41 00000000:0000 0A\n 1: 0100007F:4E40 0100007F:1234 01\n 2: 0200007F:4E40 00000000:0000 0A\n";
    assert!(!is_listening(others, local));
    assert!(is_listening(
        &format!("{others} 3: {local} 00000000:0000 0A\n"),
        local
    ));
}

#[cfg(target_os = "linux")]
#[test]
fn release_observes_the_last_listener_handle() {
    let listener = reserve();
    let addr = listener.local_addr().unwrap();
    let other = listener.try_clone().unwrap();
    std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(other);
        });
        release(listener);
        drop(TcpListener::bind(addr).unwrap());
    });
}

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
    #[cfg(target_os = "linux")]
    wait_for_release(addr.port());
    #[cfg(not(target_os = "linux"))]
    wait_for_release(addr);
}

#[cfg(not(target_os = "linux"))]
fn wait_for_release(addr: std::net::SocketAddr) {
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
