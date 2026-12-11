use crate::{otlp::Event, stats::Stats};
use parking_lot::Mutex;
use std::{collections::VecDeque, sync::Arc, sync::atomic::Ordering::Relaxed};
use tokio::sync::Notify;

pub const BATCH_SIZE: usize = 512;
const MAX_ITEMS: usize = 1024;
const MAX_BYTES: usize = 4 * 1024 * 1024;

#[derive(Default)]
struct Pending {
    events: VecDeque<(Event, usize)>,
    bytes: usize,
    closed: bool,
}

pub struct Queue {
    pending: Mutex<Pending>,
    pub notify: Notify,
    stats: Arc<Stats>,
}

impl Queue {
    pub fn new(stats: Arc<Stats>) -> Self {
        Self {
            pending: Mutex::new(Pending::default()),
            notify: Notify::new(),
            stats,
        }
    }

    pub fn push(&self, event: Event) {
        let size = event.encoded_len();
        let mut pending = self.pending.lock();
        if pending.closed || size > MAX_BYTES {
            self.stats.dropped_frames.fetch_add(1, Relaxed);
            self.stats
                .error("queue closed or record exceeds queue byte budget");
            return;
        }
        let mut dropped = 0;
        while pending.events.len() >= MAX_ITEMS || pending.bytes + size > MAX_BYTES {
            if let Some((_, size)) = pending.events.pop_front() {
                pending.bytes -= size;
                dropped += 1;
            } else {
                break;
            }
        }
        if dropped > 0 {
            self.stats.dropped_frames.fetch_add(dropped, Relaxed);
            self.stats.error("queue overflow: oldest records discarded");
        }
        pending.bytes += size;
        pending.events.push_back((event, size));
        if pending.events.len() >= BATCH_SIZE {
            self.notify.notify_one();
        }
    }

    pub fn drain(&self) -> Vec<Event> {
        let mut pending = self.pending.lock();
        let count = pending.events.len().min(BATCH_SIZE);
        let result = pending.events.drain(..count).collect::<Vec<_>>();
        pending.bytes -= result.iter().map(|(_, size)| size).sum::<usize>();
        result.into_iter().map(|(event, _)| event).collect()
    }

    pub fn close(&self) {
        self.pending.lock().closed = true;
        self.notify.notify_one();
    }

    pub fn is_drained(&self) -> bool {
        let pending = self.pending.lock();
        pending.closed && pending.events.is_empty()
    }

    pub fn discard(&self) {
        let mut pending = self.pending.lock();
        let count = pending.events.len() as u64;
        pending.events.clear();
        pending.bytes = 0;
        self.stats.dropped_frames.fetch_add(count, Relaxed);
        if count > 0 {
            self.stats
                .error("shutdown deadline: pending records discarded");
        }
    }
}
