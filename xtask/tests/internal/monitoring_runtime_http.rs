use std::{
    collections::BTreeMap,
    io::{Read, Write},
    net::{Ipv4Addr, SocketAddrV4, TcpListener, TcpStream},
    thread,
    time::Duration,
};
#[derive(Clone)]
pub(super) struct HttpRequest {
    pub(super) method: String,
    pub(super) path: String,
    pub(super) headers: BTreeMap<String, String>,
    pub(super) body: Vec<u8>,
}

pub(super) struct MockHttp {
    pub(super) url: String,
}

pub(super) fn mock_http(
    requests: usize,
    mut handler: impl FnMut(HttpRequest) -> (u16, &'static str, Vec<u8>) + Send + 'static,
) -> MockHttp {
    let listener = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::LOCALHOST, 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    let (ready, started) = std::sync::mpsc::sync_channel(0);
    thread::spawn(move || {
        ready.send(()).unwrap();
        for _ in 0..requests {
            let (mut stream, _) = listener.accept().unwrap();
            let request = read_http_request(&mut stream);
            let (status, content_type, body) = handler(request);
            write_http_response(&mut stream, status, content_type, &body);
        }
    });
    started.recv_timeout(Duration::from_secs(5)).unwrap();
    MockHttp {
        url: format!("http://127.0.0.1:{port}"),
    }
}

fn read_http_request(stream: &mut TcpStream) -> HttpRequest {
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    let mut raw = Vec::new();
    let mut block = [0_u8; 4096];
    loop {
        let read = stream.read(&mut block).unwrap();
        assert!(read > 0);
        raw.extend_from_slice(&block[..read]);
        if let Some(end) = raw.windows(4).position(|value| value == b"\r\n\r\n") {
            let headers = std::str::from_utf8(&raw[..end]).unwrap().to_owned();
            let length = headers
                .lines()
                .filter_map(|line| line.split_once(':'))
                .find(|(name, _)| name.trim().eq_ignore_ascii_case("content-length"))
                .map(|(_, value)| value.trim().parse::<usize>().unwrap())
                .unwrap_or(0);
            while raw.len() < end + 4 + length {
                let read = stream.read(&mut block).unwrap();
                assert!(read > 0);
                raw.extend_from_slice(&block[..read]);
            }
            let mut lines = headers.lines();
            let mut request_line = lines.next().unwrap().split_whitespace();
            let method = request_line.next().unwrap().to_owned();
            let path = request_line.next().unwrap().to_owned();
            let headers = lines
                .filter_map(|line| line.split_once(':'))
                .map(|(name, value)| (name.trim().to_ascii_lowercase(), value.trim().to_owned()))
                .collect();
            return HttpRequest {
                method,
                path,
                headers,
                body: raw[end + 4..end + 4 + length].to_vec(),
            };
        }
    }
}

fn write_http_response(stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]) {
    write!(
        stream,
        "HTTP/1.1 {status} Test\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )
    .unwrap();
    stream.write_all(body).unwrap();
    stream.flush().unwrap();
}
