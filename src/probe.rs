use crate::{config::Config, export};
use anyhow::ensure;
#[cfg(unix)]
use {
    crate::stats::Snapshot,
    anyhow::Context,
    rmpv::Value,
    std::time::{Duration, SystemTime},
    tokio::{io::AsyncWriteExt, net::UnixStream},
};

pub async fn healthcheck(config: &Config) -> anyhow::Result<()> {
    #[cfg(unix)]
    verify_bound_sockets(config)?;
    let response = export::client()?
        .get(format!("{}/readyz", config.admin_endpoint()))
        .send()
        .await?;
    ensure!(response.status() == 200, "bridge is not ready");
    let body = export::bounded_body(response, 5).await?;
    ensure!(body == b"ready", "unexpected readiness response");
    Ok(())
}

#[cfg(unix)]
fn verify_bound_sockets(config: &Config) -> anyhow::Result<()> {
    use std::os::unix::fs::FileTypeExt;
    #[cfg(target_os = "linux")]
    let table = {
        use std::io::Read;
        let file = std::fs::File::open("/proc/net/unix").context("open /proc/net/unix")?;
        let mut content = String::new();
        file.take(4 * 1024 * 1024)
            .read_to_string(&mut content)
            .context("read /proc/net/unix")?;
        content
    };
    for path in [&config.fluent_socket, &config.mdm_socket] {
        let metadata = std::fs::symlink_metadata(path)
            .with_context(|| format!("inspect socket {}", path.display()))?;
        ensure!(
            metadata.file_type().is_socket(),
            "path is not a Unix socket: {}",
            path.display()
        );
        #[cfg(target_os = "linux")]
        {
            let expected = path.to_str().context("socket path must be valid UTF-8")?;
            ensure!(
                proc_net_unix_has_listener(&table, expected),
                "socket is not bound and listening in /proc/net/unix: {}",
                path.display()
            );
        }
    }
    Ok(())
}

pub fn proc_net_unix_has_listener(table: &str, path: &str) -> bool {
    let expected = normalize_var_run(path);
    table.lines().skip(1).any(|line| {
        let Some((flags, kind, state, addr)) = split_proc_unix_line(line) else {
            return false;
        };
        let listening = u32::from_str_radix(flags, 16).is_ok_and(|value| value & 0x0001_0000 != 0);
        listening && kind == "0001" && state == "01" && normalize_var_run(addr) == expected
    })
}

fn split_proc_unix_line(line: &str) -> Option<(&str, &str, &str, &str)> {
    let mut rest = line.trim_end_matches(['\r', '\n']);
    let mut cols = [""; 7];
    for col in &mut cols {
        rest = rest.trim_start();
        let end = rest.find(char::is_whitespace)?;
        *col = &rest[..end];
        rest = &rest[end..];
    }
    let addr = rest.trim_start();
    (!addr.is_empty()).then_some((cols[3], cols[4], cols[5], addr))
}

fn normalize_var_run(path: &str) -> &str {
    path.strip_prefix("/var/run/")
        .map_or(path, |_| &path["/var".len()..])
}

#[cfg(unix)]
pub async fn run(config: &Config, admin: &str) -> anyhow::Result<()> {
    let url = reqwest::Url::parse(admin)?;
    ensure!(
        url.scheme() == "http"
            && url.username().is_empty()
            && url.password().is_none()
            && url.query().is_none()
            && url.fragment().is_none(),
        "probe admin endpoint must be credential-free HTTP"
    );
    let client = export::client()?;
    let before = stats(&client, admin).await?;
    let duration = SystemTime::now().duration_since(SystemTime::UNIX_EPOCH)?;
    let record = Value::Map(vec![
        ("env_time".into(), duration.as_secs().into()),
        ("body".into(), "montblanc startup smoke".into()),
        ("env_cloud_role".into(), "montblanc-smoke".into()),
        ("severityNumber".into(), 9.into()),
    ]);
    let frame = Value::Array(vec![
        "Log".into(),
        Value::Array(vec![Value::Array(vec![duration.as_secs().into(), record])]),
    ]);
    let mut bytes = Vec::new();
    rmpv::encode::write_value(&mut bytes, &frame)?;
    UnixStream::connect(&config.fluent_socket)
        .await
        .context("connect Fluent smoke socket")?
        .write_all(&bytes)
        .await?;
    let timestamp = u64::try_from(duration.as_nanos() / 100)?
        .checked_add(116_444_736_000_000_000)
        .context("smoke FILETIME overflow")?;
    let mut value = timestamp.to_le_bytes().to_vec();
    value.extend_from_slice(&1_u64.to_le_bytes());
    let mut payload = Vec::new();
    for (tag, value) in [
        (3, b"montblanc.smoke".as_slice()),
        (1, b"local-dev".as_slice()),
        (2, b"Montblanc".as_slice()),
        (4, &[0, 0]),
        (5, value.as_slice()),
    ] {
        payload.push(tag);
        payload.extend_from_slice(&u16::try_from(value.len())?.to_le_bytes());
        payload.extend_from_slice(value);
    }
    let mut bytes = 70_u16.to_le_bytes().to_vec();
    bytes.extend_from_slice(&u16::try_from(payload.len())?.to_le_bytes());
    bytes.extend(payload);
    UnixStream::connect(&config.mdm_socket)
        .await
        .context("connect MDM smoke socket")?
        .write_all(&bytes)
        .await?;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let current = stats(&client, admin).await?;
        ensure!(
            current.decode_errors == before.decode_errors
                && current.dropped_frames == before.dropped_frames,
            "bridge reported a decoding or delivery failure during startup smoke"
        );
        if current.logs_received > before.logs_received
            && current.metrics_received > before.metrics_received
            && current.otlp_exported >= before.otlp_exported + 2
        {
            println!(r#"{{"fluent":"accepted","mdm":"accepted","otlp":"exported"}}"#);
            return Ok(());
        }
        ensure!(
            tokio::time::Instant::now() < deadline,
            "startup smoke delivery timed out"
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

#[cfg(unix)]
async fn stats(client: &reqwest::Client, endpoint: &str) -> anyhow::Result<Snapshot> {
    let response = client
        .get(format!("{}/stats", endpoint.trim_end_matches('/')))
        .send()
        .await?;
    ensure!(response.status() == 200, "could not read bridge statistics");
    let bytes = export::bounded_body(response, 64 * 1024).await?;
    Ok(serde_json::from_slice(&bytes)?)
}
