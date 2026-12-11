use crate::{otlp::Event, queue::Queue, stats::Stats};
use opentelemetry_proto::tonic::collector::{
    logs::v1::{ExportLogsServiceRequest, ExportLogsServiceResponse},
    metrics::v1::{ExportMetricsServiceRequest, ExportMetricsServiceResponse},
    trace::v1::{ExportTraceServiceRequest, ExportTraceServiceResponse},
};
use prost::Message;
use reqwest::Client;
use std::{sync::Arc, sync::atomic::Ordering::Relaxed, time::Duration};

pub fn client() -> anyhow::Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(2))
        .connect_timeout(Duration::from_secs(1))
        .redirect(reqwest::redirect::Policy::none())
        .no_proxy()
        .build()?)
}

pub async fn run(queue: Arc<Queue>, stats: Arc<Stats>, endpoint: String, client: Client) {
    let mut interval = tokio::time::interval(Duration::from_millis(500));
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = queue.notify.notified() => {}
        }
        let batch = queue.drain();
        let mut logs = ExportLogsServiceRequest::default();
        let mut traces = ExportTraceServiceRequest::default();
        let mut metrics = ExportMetricsServiceRequest::default();
        for event in batch {
            match event {
                Event::Log(value) => logs.resource_logs.push(value),
                Event::Trace(value) => traces.resource_spans.push(value),
                Event::Metric(value) => metrics.resource_metrics.push(value),
            }
        }
        // Independent signals must not make three stalled-collector timeouts serial.
        tokio::join!(
            send(
                &client,
                &endpoint,
                "logs",
                logs.resource_logs.len(),
                logs.encode_to_vec(),
                &stats,
            ),
            send(
                &client,
                &endpoint,
                "traces",
                traces.resource_spans.len(),
                traces.encode_to_vec(),
                &stats,
            ),
            send(
                &client,
                &endpoint,
                "metrics",
                metrics.resource_metrics.len(),
                metrics.encode_to_vec(),
                &stats,
            ),
        );
        if queue.is_drained() {
            return;
        }
    }
}

async fn send(
    client: &Client,
    endpoint: &str,
    signal: &str,
    count: usize,
    bytes: Vec<u8>,
    stats: &Stats,
) {
    if count == 0 {
        return;
    }
    match request(client, endpoint, signal, bytes).await {
        Ok((rejected, warning)) if rejected <= count as u64 => {
            stats
                .otlp_exported
                .fetch_add(count as u64 - rejected, Relaxed);
            if rejected > 0 {
                stats.dropped_frames.fetch_add(rejected, Relaxed);
                stats.error(format!(
                    "OTLP {signal}: collector rejected {rejected} records"
                ));
            } else if warning {
                stats.error(format!(
                    "OTLP {signal}: collector reported a partial-success warning"
                ));
            }
        }
        result => {
            stats.dropped_frames.fetch_add(count as u64, Relaxed);
            let reason = match result {
                Ok(_) => "invalid partial-success rejection count".into(),
                Err(error) => error.to_string(),
            };
            stats.error(format!("OTLP {signal}: {reason}"));
        }
    }
}

async fn request(
    client: &Client,
    endpoint: &str,
    signal: &str,
    bytes: Vec<u8>,
) -> anyhow::Result<(u64, bool)> {
    let response = client
        .post(format!("{endpoint}/v1/{signal}"))
        .header("Content-Type", "application/x-protobuf")
        .body(bytes)
        .send()
        .await
        .map_err(|error| error.without_url())?;
    anyhow::ensure!(response.status() == 200, "HTTP {}", response.status());
    let body = bounded_body(response, 64 * 1024).await?;
    let partial = match signal {
        "logs" => ExportLogsServiceResponse::decode(body.as_slice())?
            .partial_success
            .map(|value| (value.rejected_log_records, !value.error_message.is_empty())),
        "traces" => ExportTraceServiceResponse::decode(body.as_slice())?
            .partial_success
            .map(|value| (value.rejected_spans, !value.error_message.is_empty())),
        "metrics" => ExportMetricsServiceResponse::decode(body.as_slice())?
            .partial_success
            .map(|value| (value.rejected_data_points, !value.error_message.is_empty())),
        _ => anyhow::bail!("unsupported export signal"),
    };
    let (rejected, warning) = partial.unwrap_or((0, false));
    Ok((u64::try_from(rejected)?, warning))
}

pub async fn bounded_body(
    mut response: reqwest::Response,
    limit: usize,
) -> anyhow::Result<Vec<u8>> {
    let mut body = Vec::new();
    while let Some(chunk) = response.chunk().await? {
        anyhow::ensure!(
            body.len() + chunk.len() <= limit,
            "HTTP response exceeds limit"
        );
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}
