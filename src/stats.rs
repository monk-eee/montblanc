use parking_lot::Mutex;
use serde::{Deserialize, Serialize};
use std::sync::atomic::{AtomicU64, Ordering::Relaxed};

#[derive(Default)]
pub struct Stats {
    pub logs_received: AtomicU64,
    pub traces_received: AtomicU64,
    pub metrics_received: AtomicU64,
    pub otlp_exported: AtomicU64,
    pub decode_errors: AtomicU64,
    pub dropped_frames: AtomicU64,
    pub validation_warnings: AtomicU64,
    last_error: Mutex<Option<String>>,
}

#[derive(Deserialize, Serialize)]
pub struct Snapshot {
    pub logs_received: u64,
    pub traces_received: u64,
    pub metrics_received: u64,
    pub otlp_exported: u64,
    pub decode_errors: u64,
    pub dropped_frames: u64,
    pub validation_warnings: u64,
    pub last_error: Option<String>,
}

impl Stats {
    pub fn snapshot(&self) -> Snapshot {
        Snapshot {
            logs_received: self.logs_received.load(Relaxed),
            traces_received: self.traces_received.load(Relaxed),
            metrics_received: self.metrics_received.load(Relaxed),
            otlp_exported: self.otlp_exported.load(Relaxed),
            decode_errors: self.decode_errors.load(Relaxed),
            dropped_frames: self.dropped_frames.load(Relaxed),
            validation_warnings: self.validation_warnings.load(Relaxed),
            last_error: self.last_error.lock().clone(),
        }
    }

    pub fn error(&self, message: impl Into<String>) {
        let message = message.into().chars().take(512).collect::<String>();
        tracing::warn!(error = %message, "bridge failure");
        *self.last_error.lock() = Some(message);
    }

    pub fn decode_error(&self, error: impl std::fmt::Display) {
        self.decode_errors.fetch_add(1, Relaxed);
        self.dropped_frames.fetch_add(1, Relaxed);
        self.error(error.to_string());
    }
}
