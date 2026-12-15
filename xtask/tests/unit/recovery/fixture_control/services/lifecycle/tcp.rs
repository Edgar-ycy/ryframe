use super::*;
use netstat2::{ProtocolSocketInfo, SocketInfo, TcpSocketInfo, TcpState};
use std::net::{Ipv6Addr, SocketAddr, TcpListener, TcpStream};

fn row(state: TcpState, pids: Vec<u32>) -> SocketInfo {
    SocketInfo {
        protocol_socket_info: ProtocolSocketInfo::Tcp(TcpSocketInfo {
            local_addr: Ipv4Addr::LOCALHOST.into(),
            local_port: 5432,
            remote_addr: Ipv4Addr::LOCALHOST.into(),
            remote_port: 3210,
            state,
        }),
        associated_pids: pids,
    }
}

#[test]
fn table_errors_and_uncertain_owners_do_not_succeed_after_a_match() {
    let valid = row(TcpState::Listen, vec![42]);
    for invalid in [
        Err(netstat2::error::Error::FailedToAllocateBuffer),
        Ok(row(TcpState::Unknown, vec![42])),
        Ok(row(TcpState::Listen, vec![])),
        Ok(row(TcpState::Listen, vec![42, 43])),
    ] {
        assert!(select_rows([Ok(valid.clone()), invalid], 5432, None).is_err());
    }
}

#[test]
fn reverse_tuple_retains_duplicate_and_foreign_owners_and_excludes_wrong_peers() {
    let client = SocketAddr::from((Ipv4Addr::LOCALHOST, 3210));
    let entries = || [42, 42, 43].map(|pid| Ok(row(TcpState::Established, vec![pid])));
    let local = IpAddr::V4(Ipv4Addr::LOCALHOST);
    assert_eq!(
        select_rows(entries(), 5432, Some(client)).unwrap(),
        [(local, 42), (local, 42), (local, 43)]
    );
    for other in [
        SocketAddr::from((Ipv4Addr::LOCALHOST, 3211)),
        SocketAddr::from((Ipv4Addr::new(127, 0, 0, 2), 3210)),
    ] {
        assert!(
            select_rows(entries(), 5432, Some(other))
                .unwrap()
                .is_empty()
        );
    }
    assert!(select_rows(entries(), 5432, None).unwrap().is_empty());
    assert!(
        select_rows(entries(), 5433, Some(client))
            .unwrap()
            .is_empty()
    );
}

#[test]
fn observes_live_dual_stack_listeners_and_exact_reverse_connection() {
    let pid = std::process::id();
    let identity = common::process_identity(pid).unwrap().unwrap();
    for ip in [
        IpAddr::V4(Ipv4Addr::LOCALHOST),
        IpAddr::V6(Ipv6Addr::LOCALHOST),
    ] {
        let socket = TcpListener::bind((ip, 0)).unwrap();
        let addr = socket.local_addr().unwrap();
        let port = addr.port();
        listener_at(&identity, ip, port).unwrap();
        assert!(
            platform_listener(pid.wrapping_add(1), ip, port, ListenerMode::Exclusive)
                .unwrap()
                .foreign
        );
        let stream = TcpStream::connect(addr).unwrap();
        let (server, _) = socket.accept().unwrap();
        if ip.is_ipv4() {
            require_loopback_peer(&identity, &stream).unwrap();
        } else {
            assert!(require_loopback_peer(&identity, &stream).is_err());
        }
        drop((stream, server, socket));
        assert!(listener_at(&identity, ip, port).is_err());
    }
}
