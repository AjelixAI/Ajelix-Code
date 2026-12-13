//! Data-oriented 60fps streaming delta batcher.
//!
//! Coalesces high-frequency token deltas (`content` / `reasoning`) into a single
//! pre-allocated contiguous `String` slab and flushes on a **fixed frame deadline**
//! (16 ms by default) or byte threshold — avoiding both IPC flooding (300+ events/s
//! on fast local models) and starvation (sliding inactivity timeouts that never fire
//! while tokens arrive continuously).
//!
//! Serializes JSON directly into a reusable payload buffer without allocating an
//! intermediate `serde_json::Value` tree.

use std::time::{Duration, Instant};

/// Target frame interval (~60 fps).
pub const DEFAULT_FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Immediate flush threshold so a single giant chunk never sits waiting for a tick.
pub const DEFAULT_MAX_FRAME_BYTES: usize = 4 * 1024;

/// Compact `Copy` tag replacing heap-allocated channel `String`s on every delta.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum DeltaChannel {
    Content = 0,
    Reasoning = 1,
}

impl DeltaChannel {
    #[inline]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Content => "content",
            Self::Reasoning => "reasoning",
        }
    }
}

/// A ready-to-emit serialized frame produced by [`StreamFrameBatcher`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StreamFrame {
    pub channel: DeltaChannel,
    pub json_payload: String,
}

/// Reusable, contiguous-buffer coalescer for a single streaming run.
pub struct StreamFrameBatcher {
    channel: Option<DeltaChannel>,
    slab: String,
    json_scratch: String,
    frame_deadline: Option<Instant>,
    frame_interval: Duration,
    max_frame_bytes: usize,
}

impl StreamFrameBatcher {
    pub fn new() -> Self {
        Self::with_limits(DEFAULT_FRAME_INTERVAL, DEFAULT_MAX_FRAME_BYTES)
    }

    pub fn with_limits(frame_interval: Duration, max_frame_bytes: usize) -> Self {
        Self {
            channel: None,
            slab: String::with_capacity(max_frame_bytes.min(4096)),
            json_scratch: String::with_capacity(max_frame_bytes.min(4096) + 32),
            frame_deadline: None,
            frame_interval,
            max_frame_bytes: max_frame_bytes.max(64),
        }
    }

    /// True if buffered bytes are waiting to be flushed.
    #[inline]
    pub fn has_pending(&self) -> bool {
        !self.slab.is_empty()
    }

    /// Remaining duration until the active frame deadline, or `None` when idle.
    ///
    /// Returns `Some(Duration::ZERO)` if the deadline has already elapsed.
    #[inline]
    pub fn time_until_flush(&self, now: Instant) -> Option<Duration> {
        self.frame_deadline
            .map(|deadline| deadline.saturating_duration_since(now))
    }

    /// Push a delta slice into the contiguous slab.
    ///
    /// Returns a [`StreamFrame`] immediately if:
    /// - The channel switched (flushes the previous channel first, then buffers the new delta), OR
    /// - The slab reached `max_frame_bytes`, OR
    /// - The fixed frame deadline has already elapsed.
    pub fn push(&mut self, channel: DeltaChannel, delta: &str, now: Instant) -> Option<StreamFrame> {
        if delta.is_empty() {
            return None;
        }

        // Channel switch: flush previous channel before starting the new one.
        if let Some(active) = self.channel {
            if active != channel {
                let flushed = self.flush();
                self.channel = Some(channel);
                self.slab.push_str(delta);
                self.frame_deadline = Some(now + self.frame_interval);
                return flushed;
            }
        } else {
            self.channel = Some(channel);
            self.frame_deadline = Some(now + self.frame_interval);
        }

        self.slab.push_str(delta);

        let deadline_elapsed = self.frame_deadline.is_some_and(|d| now >= d);
        if self.slab.len() >= self.max_frame_bytes || deadline_elapsed {
            self.flush()
        } else {
            None
        }
    }

    /// Flush any pending buffered text into a serialized JSON frame, keeping
    /// the underlying slab capacity warm for subsequent frames.
    pub fn flush(&mut self) -> Option<StreamFrame> {
        let channel = self.channel.take()?;
        self.frame_deadline = None;
        if self.slab.is_empty() {
            return None;
        }

        // Serialize `{"content":"..."}` or `{"reasoning":"..."}` directly
        // without allocating a `serde_json::Value` tree.
        self.json_scratch.clear();
        self.json_scratch.push_str("{\"");
        self.json_scratch.push_str(channel.as_str());
        self.json_scratch.push_str("\":");
        // serde_json::to_string on `&str` produces a valid JSON string literal.
        let encoded = serde_json::to_string(&self.slab).unwrap_or_else(|_| "\"\"".to_owned());
        self.json_scratch.push_str(&encoded);
        self.json_scratch.push('}');

        self.slab.clear();

        Some(StreamFrame {
            channel,
            json_payload: self.json_scratch.clone(),
        })
    }
}

impl Default for StreamFrameBatcher {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn coalesces_within_frame_and_flushes_at_fixed_deadline_without_starvation() {
        let mut batcher = StreamFrameBatcher::with_limits(Duration::from_millis(16), 4096);
        let t0 = Instant::now();

        // Fast stream: 1 token every 4ms. A sliding timeout would starve; fixed deadline flushes at 16ms.
        assert!(batcher.push(DeltaChannel::Content, "hel", t0).is_none());
        assert!(batcher
            .push(DeltaChannel::Content, "lo ", t0 + Duration::from_millis(4))
            .is_none());
        assert!(batcher
            .push(DeltaChannel::Content, "wor", t0 + Duration::from_millis(8))
            .is_none());
        assert!(batcher
            .push(DeltaChannel::Content, "ld", t0 + Duration::from_millis(12))
            .is_none());

        let frame = batcher
            .push(DeltaChannel::Content, "!", t0 + Duration::from_millis(16))
            .expect("fixed 16ms deadline must flush even under continuous token arrival");

        assert_eq!(frame.channel, DeltaChannel::Content);
        assert_eq!(frame.json_payload, r#"{"content":"hello world!"}"#);
        assert!(!batcher.has_pending());
    }

    #[test]
    fn channel_switch_flushes_prior_channel_and_preserves_order() {
        let mut batcher = StreamFrameBatcher::with_limits(Duration::from_millis(16), 4096);
        let t0 = Instant::now();

        assert!(batcher.push(DeltaChannel::Reasoning, "think ", t0).is_none());
        assert!(batcher
            .push(DeltaChannel::Reasoning, "step", t0 + Duration::from_millis(2))
            .is_none());

        let flushed = batcher
            .push(DeltaChannel::Content, "answer", t0 + Duration::from_millis(3))
            .expect("channel switch must flush prior channel immediately");
        assert_eq!(flushed.channel, DeltaChannel::Reasoning);
        assert_eq!(flushed.json_payload, r#"{"reasoning":"think step"}"#);

        let second = batcher.flush().expect("new channel remains buffered");
        assert_eq!(second.channel, DeltaChannel::Content);
        assert_eq!(second.json_payload, r#"{"content":"answer"}"#);
    }

    #[test]
    fn threshold_flushes_large_chunks_and_escapes_json_properly() {
        let mut batcher = StreamFrameBatcher::with_limits(Duration::from_millis(16), 64);
        let t0 = Instant::now();
        let big = "line 1\n\"quoted\"\t".repeat(6);

        let frame = batcher
            .push(DeltaChannel::Content, &big, t0)
            .expect("exceeding max_frame_bytes must flush immediately");
        let parsed: serde_json::Value = serde_json::from_str(&frame.json_payload).unwrap();
        assert_eq!(parsed["content"].as_str(), Some(big.as_str()));
    }
}
