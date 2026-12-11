#![cfg(unix)]

mod support;

use opentelemetry_proto::tonic::collector::{
    logs::v1::{ExportLogsPartialSuccess, ExportLogsServiceRequest, ExportLogsServiceResponse},
    metrics::v1::ExportMetricsServiceRequest,
    trace::v1::ExportTraceServiceRequest,
};
use prost::Message;
use serde_json::Value;
use std::{
    collections::BTreeMap,
    io::{BufRead, BufReader, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    os::unix::{fs::PermissionsExt, net::UnixStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering::Relaxed},
        mpsc,
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};
use support::*;

enum CollectorMode {
    Ok,
    Fail,
    RejectOne,
    Warn,
    Stall,
}

struct Collector {
    address: SocketAddr,
    received: mpsc::Receiver<(String, Vec<u8>)>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Collector {
    fn new(mode: CollectorMode) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let (sender, received) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = thread::spawn(move || {
            while !stopping.load(Relaxed) {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        stream
                            .set_read_timeout(Some(Duration::from_secs(2)))
                            .unwrap();
                        let (path, body) = read_request(&mut stream);
                        if matches!(mode, CollectorMode::Stall) {
                            sender.send((path, body)).unwrap();
                            while !stopping.load(Relaxed) {
                                thread::sleep(Duration::from_millis(5));
                            }
                            break;
                        }
                        let response = match mode {
                            CollectorMode::RejectOne | CollectorMode::Warn => {
                                ExportLogsServiceResponse {
                                    partial_success: Some(ExportLogsPartialSuccess {
                                        rejected_log_records: i64::from(matches!(
                                            mode,
                                            CollectorMode::RejectOne
                                        )),
                                        error_message: "synthetic partial failure".into(),
                                    }),
                                }
                                .encode_to_vec()
                            }
                            _ => Vec::new(),
                        };
                        let status = if matches!(mode, CollectorMode::Fail) {
                            503
                        } else {
                            200
                        };
                        let header = format!(
                            "HTTP/1.1 {status} Result\r\nContent-Type: application/x-protobuf\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            response.len()
                        );
                        stream.write_all(header.as_bytes()).unwrap();
                        stream.write_all(&response).unwrap();
                        sender.send((path, body)).unwrap();
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        thread::sleep(Duration::from_millis(5));
                    }
                    Err(error) => panic!("collector accept failed: {error}"),
                }
            }
        });
        Self {
            address,
            received,
            stop,
            thread: Some(thread),
        }
    }

    fn next(&self) -> (String, Vec<u8>) {
        self.received.recv_timeout(Duration::from_secs(5)).unwrap()
    }
}

impl Drop for Collector {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        self.thread.take().unwrap().join().unwrap();
    }
}

fn read_request(stream: &mut TcpStream) -> (String, Vec<u8>) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader.read_line(&mut line).unwrap();
    let path = line.split_whitespace().nth(1).unwrap().to_owned();
    let mut length = None;
    loop {
        line.clear();
        reader.read_line(&mut line).unwrap();
        if line == "\r\n" {
            break;
        }
        if let Some((key, value)) = line.split_once(':') {
            if key.eq_ignore_ascii_case("content-length") {
                length = Some(value.trim().parse::<usize>().unwrap());
            }
            if key.eq_ignore_ascii_case("content-type") {
                assert_eq!(value.trim(), "application/x-protobuf");
            }
        }
    }
    let length = length.unwrap();
    assert!(length < 8 * 1024 * 1024);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).unwrap();
    (path, body)
}

fn binary() -> PathBuf {
    std::env::var_os("MONTBLANC_TEST_BINARY")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(env!("CARGO_BIN_EXE_montblanc")))
}

struct Bridge {
    child: Child,
    directory: tempfile::TempDir,
    address: SocketAddr,
    stderr: Arc<Mutex<String>>,
    logging: Option<JoinHandle<()>>,
}

impl Bridge {
    fn start(collector: &Collector) -> Self {
        Self::start_in(collector, tempfile::tempdir().unwrap())
    }

    fn command(directory: &Path) -> Command {
        let mut command = Command::new(binary());
        command
            .env("GENEVA_FLUENT_SOCKET", directory.join("fluent.sock"))
            .env("GENEVA_MDM_SOCKET", directory.join("mdm.sock"))
            .env("GENEVA_ADMIN_ADDR", "127.0.0.1:0");
        command
    }

    fn start_in(collector: &Collector, directory: tempfile::TempDir) -> Self {
        let started = Instant::now();
        let mut child = Self::command(directory.path())
            .env(
                "OTEL_EXPORTER_OTLP_ENDPOINT",
                format!("http://{}", collector.address),
            )
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        let stderr = Arc::new(Mutex::new(String::new()));
        let output = child.stderr.take().unwrap();
        let log = stderr.clone();
        let (sender, receiver) = mpsc::channel();
        let logging = thread::spawn(move || {
            for line in BufReader::new(output).lines() {
                let line = line.unwrap();
                log.lock().unwrap().push_str(&format!("{line}\n"));
                if let Ok(value) = serde_json::from_str::<Value>(&line)
                    && value["fields"]["message"] == "Montblanc ready"
                {
                    sender
                        .send(value["fields"]["admin"].as_str().unwrap().parse().unwrap())
                        .unwrap();
                }
            }
        });
        let address = match receiver.recv_timeout(Duration::from_secs(10)) {
            Ok(address) => address,
            Err(error) => {
                child.kill().unwrap();
                child.wait().unwrap();
                logging.join().unwrap();
                panic!("bridge startup failed: {error}: {}", stderr.lock().unwrap());
            }
        };
        let bridge = Self {
            child,
            directory,
            address,
            stderr,
            logging: Some(logging),
        };
        assert_eq!(bridge.get("/readyz"), (200, b"ready".to_vec()));
        let elapsed = started.elapsed();
        let status =
            std::fs::read_to_string(format!("/proc/{}/status", bridge.child.id())).unwrap();
        let rss_kib = status
            .lines()
            .find_map(|line| line.strip_prefix("VmRSS:"))
            .unwrap()
            .split_whitespace()
            .next()
            .unwrap()
            .parse::<u64>()
            .unwrap();
        eprintln!("startup={}ms rss={}KiB", elapsed.as_millis(), rss_kib);
        if !cfg!(debug_assertions) {
            assert!(elapsed < Duration::from_millis(200), "startup {elapsed:?}");
            assert!(rss_kib < 30 * 1024, "RSS {rss_kib} KiB");
        }
        bridge
    }

    fn get(&self, path: &str) -> (u16, Vec<u8>) {
        let mut stream = TcpStream::connect(self.address).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        write!(
            stream,
            "GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n"
        )
        .unwrap();
        let mut response = Vec::new();
        stream.read_to_end(&mut response).unwrap();
        let separator = response
            .windows(4)
            .position(|bytes| bytes == b"\r\n\r\n")
            .unwrap();
        let headers = std::str::from_utf8(&response[..separator]).unwrap();
        let status = headers.split_whitespace().nth(1).unwrap().parse().unwrap();
        (status, response[separator + 4..].to_vec())
    }

    fn stats(&self) -> Value {
        let (status, bytes) = self.get("/stats");
        assert_eq!(status, 200);
        serde_json::from_slice(&bytes).unwrap()
    }

    fn wait(&self, predicate: impl Fn(&Value) -> bool) -> Value {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let value = self.stats();
            if predicate(&value) {
                return value;
            }
            assert!(
                Instant::now() < deadline,
                "stats: {value}; logs: {}",
                self.stderr.lock().unwrap()
            );
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn send(&self, path: &str, bytes: &[u8]) {
        let mut stream = UnixStream::connect(self.directory.path().join(path)).unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        for chunk in bytes.chunks(7) {
            stream.write_all(chunk).unwrap();
        }
    }
}

impl Drop for Bridge {
    fn drop(&mut self) {
        if self.child.try_wait().unwrap().is_none() {
            self.child.kill().unwrap();
        }
        self.child.wait().unwrap();
        self.logging.take().unwrap().join().unwrap();
    }
}

#[test]
fn actual_unix_streams_export_all_three_otlp_signals() {
    let collector = Collector::new(CollectorMode::Ok);
    let bridge = Bridge::start(&collector);
    bridge.send(
        "fluent.sock",
        &[
            pack(&fluent("Log", vec![log("hello")])),
            pack(&fluent("Span", vec![span()])),
        ]
        .concat(),
    );
    bridge.send("mdm.sock", &mdm());
    let requests = (0..3).map(|_| collector.next()).collect::<BTreeMap<_, _>>();
    let logs = ExportLogsServiceRequest::decode(requests["/v1/logs"].as_slice()).unwrap();
    let traces = ExportTraceServiceRequest::decode(requests["/v1/traces"].as_slice()).unwrap();
    let metrics = ExportMetricsServiceRequest::decode(requests["/v1/metrics"].as_slice()).unwrap();
    assert_eq!(
        logs.resource_logs[0].scope_logs[0].log_records[0].body,
        Some(montblanc::otlp::string("hello"))
    );
    assert_eq!(traces.resource_spans[0].scope_spans[0].spans[0].kind, 2);
    assert_eq!(
        metrics.resource_metrics[0].scope_metrics[0].metrics[0].name,
        "probe.counter"
    );
    let stats = bridge.wait(|value| value["otlp_exported"] == 3);
    assert_eq!(stats["logs_received"], 1);
    assert_eq!(stats["traces_received"], 1);
    assert_eq!(stats["metrics_received"], 1);
    assert_eq!(stats["decode_errors"], 0);
    assert!(stats["last_error"].is_null());
    assert_eq!(
        std::fs::metadata(bridge.directory.path().join("fluent.sock"))
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o666
    );
}

#[test]
fn malformed_client_does_not_stop_later_valid_clients() {
    let collector = Collector::new(CollectorMode::Ok);
    let bridge = Bridge::start(&collector);
    bridge.send("fluent.sock", &[0xc1]);
    bridge.wait(|value| value["decode_errors"] == 1);
    bridge.send("fluent.sock", &pack(&fluent("Log", vec![log("survives")])));
    let (path, bytes) = collector.next();
    assert_eq!(path, "/v1/logs");
    assert_eq!(
        ExportLogsServiceRequest::decode(bytes.as_slice())
            .unwrap()
            .resource_logs
            .len(),
        1
    );
    let stats = bridge.wait(|value| value["otlp_exported"] == 1);
    assert_eq!(stats["dropped_frames"], 1);
}

#[test]
fn collector_failure_is_not_counted_as_delivery() {
    let collector = Collector::new(CollectorMode::Fail);
    let bridge = Bridge::start(&collector);
    bridge.send(
        "fluent.sock",
        &pack(&fluent("Log", vec![log("undelivered")])),
    );
    collector.next();
    let stats = bridge.wait(|value| value["dropped_frames"] == 1);
    assert_eq!(stats["otlp_exported"], 0);
    assert!(stats["last_error"].as_str().unwrap().contains("503"));
}

#[test]
fn otlp_partial_success_counts_only_accepted_records() {
    let collector = Collector::new(CollectorMode::RejectOne);
    let bridge = Bridge::start(&collector);
    bridge.send(
        "fluent.sock",
        &pack(&fluent("Log", vec![log("one"), log("two"), log("three")])),
    );
    collector.next();
    let stats = bridge.wait(|value| value["dropped_frames"] == 1);
    assert_eq!(stats["otlp_exported"], 2);
    assert_eq!(stats["logs_received"], 3);
}

#[test]
fn collector_warning_is_visible_without_counting_accepted_records_as_lost() {
    let collector = Collector::new(CollectorMode::Warn);
    let bridge = Bridge::start(&collector);
    bridge.send("fluent.sock", &pack(&fluent("Log", vec![log("accepted")])));
    collector.next();
    let stats = bridge.wait(|value| !value["last_error"].is_null());
    assert_eq!(stats["otlp_exported"], 1);
    assert_eq!(stats["dropped_frames"], 0);
    assert!(stats["last_error"].as_str().unwrap().contains("warning"));
}

#[test]
fn stalled_collector_does_not_block_socket_ingestion_or_hide_overflow() {
    let collector = Collector::new(CollectorMode::Stall);
    let bridge = Bridge::start(&collector);
    bridge.send("fluent.sock", &pack(&fluent("Log", vec![log("inflight")])));
    collector.next();
    let started = Instant::now();
    let frame = pack(&fluent("Log", (0..100).map(|_| log("queued")).collect()));
    let mut stream = UnixStream::connect(bridge.directory.path().join("fluent.sock")).unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(1)))
        .unwrap();
    for _ in 0..30 {
        stream.write_all(&frame).unwrap();
    }
    let stats = bridge.wait(|value| value["logs_received"] == 3001);
    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(stats["otlp_exported"], 0);
    assert!(stats["dropped_frames"].as_u64().unwrap() > 0);
    assert!(stats["last_error"].as_str().unwrap().contains("overflow"));
}

#[test]
fn startup_probe_cli_requires_both_wire_protocols_and_actual_export() {
    let collector = Collector::new(CollectorMode::Ok);
    let bridge = Bridge::start(&collector);
    let output = Bridge::command(bridge.directory.path())
        .args(["probe", &format!("http://{}", bridge.address)])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let result: Value = serde_json::from_slice(&output.stdout).unwrap();
    assert_eq!(
        result,
        serde_json::json!({
            "fluent": "accepted", "mdm": "accepted", "otlp": "exported"
        })
    );
    let requests = (0..2).map(|_| collector.next()).collect::<BTreeMap<_, _>>();
    let logs = ExportLogsServiceRequest::decode(requests["/v1/logs"].as_slice()).unwrap();
    assert_eq!(
        logs.resource_logs[0].scope_logs[0].log_records[0].body,
        Some(montblanc::otlp::string("montblanc startup smoke"))
    );
    let metrics = ExportMetricsServiceRequest::decode(requests["/v1/metrics"].as_slice()).unwrap();
    assert_eq!(
        metrics.resource_metrics[0].scope_metrics[0].metrics[0].name,
        "montblanc.smoke"
    );

    let failing = Collector::new(CollectorMode::Fail);
    let bridge = Bridge::start(&failing);
    let output = Bridge::command(bridge.directory.path())
        .args(["probe", &format!("http://{}", bridge.address)])
        .output()
        .unwrap();
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("delivery failure"));
    assert!(output.stdout.is_empty());
}

#[test]
fn healthcheck_requires_bound_proc_net_unix_sockets_and_readyz() {
    let collector = Collector::new(CollectorMode::Ok);
    let bridge = Bridge::start(&collector);
    let ok = Bridge::command(bridge.directory.path())
        .env("GENEVA_ADMIN_ADDR", bridge.address.to_string())
        .arg("healthcheck")
        .output()
        .unwrap();
    assert!(
        ok.status.success(),
        "{}",
        String::from_utf8_lossy(&ok.stderr)
    );

    // A stale unbound Unix socket on disk must fail healthcheck even while /readyz returns 200.
    let stale_dir = tempfile::tempdir().unwrap();
    let stale_socket = stale_dir.path().join("stale.sock");
    drop(std::os::unix::net::UnixListener::bind(&stale_socket).unwrap());
    let stale = Bridge::command(bridge.directory.path())
        .env("GENEVA_ADMIN_ADDR", bridge.address.to_string())
        .env("GENEVA_MDM_SOCKET", &stale_socket)
        .arg("healthcheck")
        .output()
        .unwrap();
    assert!(!stale.status.success());
    assert!(String::from_utf8_lossy(&stale.stderr).contains("/proc/net/unix"));

    // A missing socket path must also fail healthcheck even while /readyz returns 200.
    let missing = Bridge::command(bridge.directory.path())
        .env("GENEVA_ADMIN_ADDR", bridge.address.to_string())
        .env(
            "GENEVA_FLUENT_SOCKET",
            stale_dir.path().join("missing.sock"),
        )
        .arg("healthcheck")
        .output()
        .unwrap();
    assert!(!missing.status.success());
}

#[test]
fn stale_socket_is_recovered_but_active_socket_and_regular_files_are_preserved() {
    let collector = Collector::new(CollectorMode::Ok);
    let directory = tempfile::tempdir().unwrap();
    let socket = directory.path().join("fluent.sock");
    drop(std::os::unix::net::UnixListener::bind(&socket).unwrap());
    let bridge = Bridge::start_in(&collector, directory);
    let failed = Bridge::command(bridge.directory.path()).output().unwrap();
    assert!(!failed.status.success());
    assert!(String::from_utf8_lossy(&failed.stderr).contains("socket is active"));
    assert_eq!(bridge.get("/readyz").0, 200);
    let directory = tempfile::tempdir().unwrap();
    let file = directory.path().join("fluent.sock");
    std::fs::write(&file, b"do not delete").unwrap();
    let failed = Bridge::command(directory.path()).output().unwrap();
    assert!(!failed.status.success());
    assert_eq!(std::fs::read(file).unwrap(), b"do not delete");
}

#[test]
fn sigterm_drains_queued_records_and_removes_owned_sockets() {
    let collector = Collector::new(CollectorMode::Ok);
    let mut bridge = Bridge::start(&collector);
    bridge.send("fluent.sock", &pack(&fluent("Log", vec![log("shutdown")])));
    bridge.wait(|value| value["logs_received"] == 1);
    assert!(
        Command::new("kill")
            .args(["-TERM", &bridge.child.id().to_string()])
            .status()
            .unwrap()
            .success()
    );
    let deadline = Instant::now() + Duration::from_secs(7);
    loop {
        if let Some(status) = bridge.child.try_wait().unwrap() {
            assert!(status.success(), "{}", bridge.stderr.lock().unwrap());
            break;
        }
        assert!(Instant::now() < deadline, "shutdown timed out");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(collector.next().0, "/v1/logs");
    assert!(!bridge.directory.path().join("fluent.sock").exists());
    assert!(!bridge.directory.path().join("mdm.sock").exists());
}

#[cfg(feature = "dotnet-tests")]
#[test]
fn real_dotnet_geneva_exporter_reaches_otlp_without_a_telemetry_adapter() {
    use opentelemetry_proto::tonic::metrics::v1::{metric, number_data_point};
    let collector = Collector::new(CollectorMode::Ok);
    let bridge = Bridge::start(&collector);
    let producer = std::env::var("MONTBLANC_DOTNET_PROBE")
        .expect("publish tests/dotnet for Linux and set MONTBLANC_DOTNET_PROBE");
    let output = Command::new(producer)
        .arg(bridge.directory.path().join("fluent.sock"))
        .arg(bridge.directory.path().join("mdm.sock"))
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stats = bridge.wait(|value| {
        value["logs_received"].as_u64().unwrap() >= 1
            && value["traces_received"].as_u64().unwrap() >= 1
            && value["metrics_received"].as_u64().unwrap() >= 3
            && value["otlp_exported"].as_u64().unwrap() >= 5
    });
    assert_eq!(stats["decode_errors"], 0, "{stats}");
    let mut logs = Vec::new();
    let mut spans = Vec::new();
    let mut metrics = Vec::new();
    while logs.is_empty() || spans.is_empty() || metrics.len() < 3 {
        let (path, bytes) = collector.next();
        match path.as_str() {
            "/v1/logs" => logs.extend(
                ExportLogsServiceRequest::decode(bytes.as_slice())
                    .unwrap()
                    .resource_logs,
            ),
            "/v1/traces" => spans.extend(
                ExportTraceServiceRequest::decode(bytes.as_slice())
                    .unwrap()
                    .resource_spans,
            ),
            "/v1/metrics" => metrics.extend(
                ExportMetricsServiceRequest::decode(bytes.as_slice())
                    .unwrap()
                    .resource_metrics,
            ),
            _ => panic!("unexpected signal"),
        }
    }
    let span = &spans[0].scope_spans[0].spans[0];
    let log = &logs[0].scope_logs[0].log_records[0];
    assert_eq!(span.name, "sdk-span");
    assert_eq!(span.kind, 2);
    assert_eq!(span.status.as_ref().unwrap().code, 2);
    assert_eq!(span.trace_id, log.trace_id);
    assert_eq!(span.span_id, log.span_id);
    let metrics = metrics
        .iter()
        .flat_map(|resource| &resource.scope_metrics)
        .flat_map(|scope| &scope.metrics)
        .map(|metric| (metric.name.as_str(), metric))
        .collect::<BTreeMap<_, _>>();
    let Some(metric::Data::Gauge(counter)) = &metrics["probe.counter"].data else {
        panic!()
    };
    assert_eq!(
        counter.data_points[0].value,
        Some(number_data_point::Value::AsInt(7))
    );
    let Some(metric::Data::Gauge(gauge)) = &metrics["probe.gauge"].data else {
        panic!()
    };
    assert_eq!(
        gauge.data_points[0].value,
        Some(number_data_point::Value::AsDouble(-2.5))
    );
    let Some(metric::Data::Histogram(histogram)) = &metrics["probe.histogram"].data else {
        panic!()
    };
    assert_eq!(histogram.data_points[0].count, 2);
    assert_eq!(histogram.data_points[0].sum, Some(10.0));
}
