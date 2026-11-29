use std::{
    io::{self, Write},
    net::{Ipv4Addr, TcpListener},
    sync::mpsc,
};

use super::*;
use crate::recovery::clone::native::s3::tests as native_s3;

#[derive(Default)]
struct NativeS3 {
    calls: AtomicUsize,
    head_error: Mutex<Option<String>>,
}

impl Transport for NativeS3 {
    fn run(&self, _: CommandSpec) -> Result<CommandOutput> {
        panic!("源对象只读观察不得启动外部命令")
    }

    fn s3(&self, request: Request) -> Result<Value> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let head = matches!(request.operation, Operation::Head { .. });
        let timeout = if head {
            Duration::from_millis(750)
        } else {
            Duration::from_secs(3)
        };
        let result = native_s3::execute_with_timeout(request, timeout);
        if head && let Err(error) = &result {
            *self.head_error.lock().unwrap() = Some(error.to_string());
        }
        result
    }
}

fn serve_owner_and_head(
    listener: TcpListener,
    finished: mpsc::Receiver<()>,
    head_response: Option<&[u8]>,
) {
    let mut owner = native_s3::accept_request(&listener);
    assert_eq!(
        native_s3::read_request_headers(&mut owner).lines().next(),
        Some(format!("GET /{BUCKET}/{SCOPE}/.ryframe-owner HTTP/1.1").as_str())
    );
    let marker = owner_body(SCOPE, BUCKET);
    owner
        .write_all(&native_s3::object_response(
            marker.len() as u64,
            marker.as_bytes(),
        ))
        .unwrap();
    drop(owner);

    let mut head = native_s3::accept_request(&listener);
    let request = native_s3::read_request_headers(&mut head);
    assert_eq!(
        request.lines().next(),
        Some(
            format!("HEAD /{BUCKET}/{SCOPE}/%E5%AF%B9%E8%B1%A1-0.bin?versionId={VERSION} HTTP/1.1")
                .as_str()
        )
    );
    let header = |name: &str| {
        request
            .lines()
            .filter_map(|line| line.split_once(':'))
            .find_map(|(key, value)| key.eq_ignore_ascii_case(name).then(|| value.trim()))
    };
    assert_eq!(header("if-match"), Some(ETAG));
    assert!(header("authorization").is_some_and(|value| value.starts_with("AWS4-HMAC-SHA256 ")));

    let held_head = if let Some(response) = head_response {
        head.write_all(response).unwrap();
        drop(head);
        None
    } else {
        Some(head)
    };
    // 不回复时等观察调用返回后才关闭连接，确保由原生客户端超时结束 HEAD。
    assert_eq!(
        finished.recv_timeout(Duration::from_secs(6)),
        Err(mpsc::RecvTimeoutError::Disconnected)
    );
    drop(held_head);
    assert!(matches!(
        listener.accept(),
        Err(error) if error.kind() == io::ErrorKind::WouldBlock
    ));
}

#[test]
fn native_source_head_timeout_preserves_failure_without_retry_or_business_get() {
    assert_native_head_failure(None, "（timeout）");
}

#[test]
fn native_source_head_403_preserves_failure_without_retry_or_credentials() {
    let body = "private-fixture-access private-fixture-secret";
    let response = format!(
        "HTTP/1.1 403 Forbidden\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    );
    assert_native_head_failure(Some(response.as_bytes()), "HTTP 403");
}

fn assert_native_head_failure(head_response: Option<&[u8]>, reason: &str) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).unwrap();
    listener.set_nonblocking(true).unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let fixture = Fixture::with_endpoint(1, &endpoint);
    let inputs = [
        fixture.work.join("export.json"),
        fixture
            .root
            .path()
            .join(".local-tests/config/app.test.toml"),
    ];
    let before = inputs.each_ref().map(|path| fs::read(path).unwrap());
    let transport = NativeS3::default();
    let result = thread::scope(|scope| {
        let (done, finished) = mpsc::channel();
        let server = scope.spawn(move || serve_owner_and_head(listener, finished, head_response));
        let source_key = key(0);
        let result = observe(
            fixture.request(),
            Selection::One {
                bucket: BUCKET,
                key: &source_key,
            },
            &transport,
            &|| Ok(()),
        );
        drop(done);
        server.join().unwrap();
        result
    });

    assert_eq!(transport.calls.load(Ordering::Relaxed), 2);
    let head_error = transport.head_error.into_inner().unwrap().unwrap();
    assert!(head_error.contains(reason), "{head_error}");
    let error = result.unwrap_err().to_string();
    assert!(error.contains("源对象只读观察未通过（heads）"));
    assert!(error.contains("禁止重试"));
    assert_eq!(
        inputs.each_ref().map(|path| fs::read(path).unwrap()),
        before
    );
    assert_failure_evidence(&fixture, [&error, &head_error]);
}

fn assert_failure_evidence(fixture: &Fixture, errors: [&str; 2]) {
    assert_eq!(
        fixture.proof("failure.json"),
        json!({"status":"source_object_observation_failed","stage":"heads",
            "error_type":"SourceObjectObservationError","export_binding":fixture.export,
            "remote_writes":0,"clone_verified":false,"restore_qualified":false})
    );
    let intent = fixture.proof("intent.json");
    assert_eq!(intent["business_get_permitted"], false);
    assert_eq!(intent["selected"], json!([BUCKET, key(0)]));
    assert_eq!(intent["export_binding"], fixture.export);
    assert_eq!(
        fixture.proof("head-0.diagnostic.json"),
        json!({"operation":"head-object","returned":false,"checkpoint_passed":true})
    );
    let marker = owner_body(SCOPE, BUCKET);
    assert_eq!(
        fs::read(fixture.directory.join("owner-before-uploads.bin")).unwrap(),
        marker.as_bytes()
    );
    assert_eq!(
        fixture.proof("owner-before-uploads.json"),
        json!({"ContentLength":marker.len(),"ContentType":"application/octet-stream",
            "ETag":"\"fixture\"","LastModified":"2026-10-22T01:02:03+00:00",
            "Metadata":{"custom":"raw-value"}})
    );
    assert_eq!(
        fixture.proof("owner-before-uploads.diagnostic.json"),
        json!({"operation":"get-object","returned":true,"checkpoint_passed":true})
    );

    let mut names = fs::read_dir(&fixture.directory)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect::<Vec<_>>();
    names.sort();
    assert_eq!(
        names,
        [
            "failure.json",
            "head-0.diagnostic.json",
            "intent.json",
            "owner-before-uploads.bin",
            "owner-before-uploads.diagnostic.json",
            "owner-before-uploads.json",
        ]
    );
    for secret in ["private-fixture-access", "private-fixture-secret"] {
        assert!(errors.iter().all(|error| !error.contains(secret)));
        for name in &names {
            assert!(
                !fs::read_to_string(fixture.directory.join(name))
                    .unwrap()
                    .contains(secret)
            );
        }
    }
}
