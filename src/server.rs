use crate::{
    config::Config,
    error::{WireError, require},
    export, fluent, mdm,
    otlp::Event,
    queue::Queue,
    stats::Stats,
};
use anyhow::Context;
use axum::{Json, Router, extract::State, http::StatusCode, routing::get};
use azuniverse_runtime::{Shutdown, exec};
use std::{
    io::ErrorKind,
    os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt},
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering::Relaxed},
    },
    time::Duration,
};
use tokio::{
    io::AsyncReadExt,
    net::{TcpListener, UnixListener, UnixStream},
    sync::Semaphore,
};
use tokio_util::task::TaskTracker;

#[derive(Clone)]
struct Admin {
    stats: Arc<Stats>,
    ready: Arc<AtomicBool>,
}

pub async fn run(config: Config) -> anyhow::Result<()> {
    let stats = Arc::new(Stats::default());
    let queue = Arc::new(Queue::new(stats.clone()));
    let client = export::client()?;
    let (fluent, _fluent_guard) = bind(&config.fluent_socket).await?;
    let (mdm, _mdm_guard) = bind(&config.mdm_socket).await?;
    let admin = TcpListener::bind(config.admin_addr)
        .await
        .context("bind Geneva admin listener")?;
    let admin_address = admin.local_addr()?;
    let state = Admin {
        stats: stats.clone(),
        ready: Arc::new(AtomicBool::new(true)),
    };
    let router = Router::new()
        .route(
            "/readyz",
            get(|State(state): State<Admin>| async move {
                if state.ready.load(Relaxed) {
                    (StatusCode::OK, "ready")
                } else {
                    (StatusCode::SERVICE_UNAVAILABLE, "stopping")
                }
            }),
        )
        .route(
            "/stats",
            get(|State(state): State<Admin>| async move { Json(state.stats.snapshot()) }),
        )
        .with_state(state.clone());
    let shutdown = Shutdown::new();
    let connections = TaskTracker::new();
    let ingress = Ingress {
        strict: config.strict,
        queue: queue.clone(),
        stats: stats.clone(),
        permits: Arc::new(Semaphore::new(32)),
        tracker: connections.clone(),
        shutdown: shutdown.clone(),
    };
    let http = exec::spawn(azuniverse_runtime::serve_arty(
        admin,
        router,
        shutdown.clone(),
    ));
    let mut exporter = exec::spawn(export::run(
        queue.clone(),
        stats.clone(),
        config.endpoint.clone(),
        client,
    ));
    tracing::info!(admin = %admin_address, "Montblanc ready");
    let result = tokio::select! {
        result = accept(fluent, Protocol::Fluent, ingress.clone()) => result,
        result = accept(mdm, Protocol::Mdm, ingress) => result,
        result = azuniverse_runtime::shutdown_on_signal(shutdown.clone(), false) => result.map_err(Into::into),
        result = &mut exporter => {
            anyhow::bail!("OTLP exporter stopped unexpectedly: {result:?}");
        }
    };
    state.ready.store(false, Relaxed);
    shutdown.trigger();
    connections.close();
    connections.wait().await;
    queue.close();
    match tokio::time::timeout(Duration::from_secs(5), &mut exporter).await {
        Ok(result) => result.map_err(|error| anyhow::anyhow!("export task failed: {error}"))?,
        Err(_) => {
            stats.error("OTLP exporter exceeded shutdown deadline");
            queue.discard();
        }
    }
    match tokio::time::timeout(Duration::from_secs(2), http).await {
        Ok(result) => result.map_err(|error| anyhow::anyhow!("admin task failed: {error}"))?,
        Err(_) => stats.error("admin server exceeded shutdown deadline"),
    }
    tracing::info!(
        exported = stats.snapshot().otlp_exported,
        dropped = stats.snapshot().dropped_frames,
        "Montblanc stopped"
    );
    result
}

#[derive(Clone, Copy)]
enum Protocol {
    Fluent,
    Mdm,
}

#[derive(Clone)]
struct Ingress {
    strict: bool,
    queue: Arc<Queue>,
    stats: Arc<Stats>,
    permits: Arc<Semaphore>,
    tracker: TaskTracker,
    shutdown: Shutdown,
}

async fn accept(
    listener: UnixListener,
    protocol: Protocol,
    ingress: Ingress,
) -> anyhow::Result<()> {
    loop {
        let (stream, _) = listener
            .accept()
            .await
            .context("accept Geneva connection")?;
        let permit = match ingress.permits.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => {
                ingress.stats.dropped_frames.fetch_add(1, Relaxed);
                ingress.stats.error("Geneva connection limit reached");
                continue;
            }
        };
        let context = ingress.clone();
        drop(exec::spawn_balanced(ingress.tracker.track_future(async move {
            let _permit = permit;
            tokio::select! {
                result = receive(stream, protocol, context.strict, context.queue, context.stats.clone()) => {
                    if let Err(error) = result {
                        context.stats.decode_error(error);
                    }
                }
                _ = context.shutdown.wait() => {}
            }
        })));
    }
}

async fn receive(
    mut stream: UnixStream,
    protocol: Protocol,
    strict: bool,
    queue: Arc<Queue>,
    stats: Arc<Stats>,
) -> crate::error::Result<()> {
    let mut buffer = Vec::new();
    let mut chunk = [0; 4096];
    loop {
        let received = if buffer.is_empty() {
            stream.read(&mut chunk).await?
        } else {
            tokio::time::timeout(Duration::from_secs(5), stream.read(&mut chunk))
                .await
                .map_err(|_| WireError::Invalid("incomplete frame timed out"))??
        };
        if received == 0 {
            return require(buffer.is_empty(), "stream ended with an incomplete frame");
        }
        buffer.extend_from_slice(&chunk[..received]);
        let mut consumed = 0;
        while let Some((events, length)) = frame(&buffer[consumed..], protocol, strict, &stats)? {
            consumed += length;
            for event in events {
                match &event {
                    Event::Log(_) => stats.logs_received.fetch_add(1, Relaxed),
                    Event::Trace(_) => stats.traces_received.fetch_add(1, Relaxed),
                    Event::Metric(_) => stats.metrics_received.fetch_add(1, Relaxed),
                };
                queue.push(event);
            }
        }
        buffer.drain(..consumed);
        require(
            buffer.len() < fluent::MAX_FRAME,
            "input exceeds frame safety limit",
        )?;
    }
}

fn frame(
    bytes: &[u8],
    protocol: Protocol,
    strict: bool,
    stats: &Stats,
) -> crate::error::Result<Option<(Vec<Event>, usize)>> {
    if bytes.is_empty() {
        return Ok(None);
    }
    match protocol {
        Protocol::Fluent => {
            let Some((value, length)) = fluent::read_value(bytes)? else {
                return Ok(None);
            };
            if length > fluent::GENEVA_FRAME_LIMIT {
                stats.validation_warnings.fetch_add(1, Relaxed);
                tracing::warn!(length, "Fluent frame exceeds Geneva limit");
                require(!strict, "strict Geneva log size validation failed")?;
            }
            Ok(Some((fluent::decode(&value)?, length)))
        }
        Protocol::Mdm => {
            if bytes.len() < 4 {
                return Ok(None);
            }
            let length = usize::from(u16::from_le_bytes([bytes[2], bytes[3]])) + 4;
            if bytes.len() < length {
                return Ok(None);
            }
            let decoded = mdm::decode(&bytes[..length], strict)?;
            for warning in decoded.warnings {
                stats.validation_warnings.fetch_add(1, Relaxed);
                tracing::warn!("{warning}");
            }
            Ok(Some((vec![decoded.event], length)))
        }
    }
}

struct SocketGuard {
    path: PathBuf,
    device: u64,
    inode: u64,
}

impl Drop for SocketGuard {
    fn drop(&mut self) {
        match std::fs::symlink_metadata(&self.path) {
            Ok(metadata) if metadata.dev() == self.device && metadata.ino() == self.inode => {
                if let Err(error) = std::fs::remove_file(&self.path) {
                    tracing::warn!(%error, "could not remove owned socket");
                }
            }
            Ok(_) => tracing::warn!("socket path was replaced; leaving replacement untouched"),
            Err(error) if error.kind() == ErrorKind::NotFound => {}
            Err(error) => tracing::warn!(%error, "could not inspect owned socket at shutdown"),
        }
    }
}

async fn bind(path: &Path) -> anyhow::Result<(UnixListener, SocketGuard)> {
    anyhow::ensure!(path.is_absolute(), "socket path must be absolute");
    let existing = match std::fs::symlink_metadata(path) {
        Ok(metadata) => Some(metadata),
        Err(error) if error.kind() == ErrorKind::NotFound => None,
        Err(error) => return Err(error).context("inspect existing socket path"),
    };
    if let Some(metadata) = existing {
        anyhow::ensure!(
            metadata.file_type().is_socket(),
            "refusing to remove non-socket path"
        );
        match tokio::time::timeout(Duration::from_millis(100), UnixStream::connect(path)).await {
            Ok(Err(error)) if error.kind() == ErrorKind::ConnectionRefused => {
                std::fs::remove_file(path).context("remove stale socket")?;
            }
            Ok(Err(error)) if error.kind() == ErrorKind::NotFound => {}
            _ => anyhow::bail!("socket is active or cannot be proven stale"),
        }
    }
    let parent = path.parent().context("socket has no parent")?.to_owned();
    exec::spawn_blocking(move || std::fs::create_dir_all(parent))
        .await
        .map_err(|error| anyhow::anyhow!("create socket directory task: {error}"))??;
    let listener = UnixListener::bind(path).context("bind Geneva socket")?;
    let metadata = std::fs::symlink_metadata(path)?;
    let guard = SocketGuard {
        path: path.into(),
        device: metadata.dev(),
        inode: metadata.ino(),
    };
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o666))
        .context("make Geneva socket accessible to service UIDs")?;
    Ok((listener, guard))
}
