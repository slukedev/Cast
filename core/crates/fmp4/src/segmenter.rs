//! Cuts a live sample stream into HLS segments on keyframe boundaries.

use bytes::Bytes;

use crate::{MuxError, Muxer, Sample};

/// Segmenter tuning.
#[derive(Debug, Clone, Copy)]
pub struct SegmenterConfig {
    /// Minimum segment length in microseconds; a cut happens at the next keyframe after this.
    pub target_us: i64,
    /// A segment still open after this long means the encoder stopped emitting keyframes. The
    /// pending samples are discarded and the segmenter waits for the next keyframe.
    pub max_segment_us: i64,
    /// Ceiling for the bytes held in the open segment.
    pub max_pending_bytes: usize,
}

impl SegmenterConfig {
    /// Slack allowed when comparing a keyframe's distance to the target. Encoders place keyframes
    /// "about" every interval: one that lands at 0.97 s would otherwise be skipped, doubling the
    /// segment to the next keyframe and with it the playlist target duration and start latency.
    fn cut_tolerance_us(&self) -> i64 {
        self.target_us / 20
    }

    /// Shortest target accepted; anything lower only produces tiny, wasteful segments.
    pub const MIN_TARGET_US: i64 = 200_000;
}

impl Default for SegmenterConfig {
    fn default() -> Self {
        Self {
            target_us: 1_000_000,
            max_segment_us: 10_000_000,
            max_pending_bytes: 32 << 20,
        }
    }
}

/// A finished media segment.
#[derive(Debug, Clone)]
pub struct Segment {
    /// Monotonic sequence number starting at 1.
    pub sequence: u32,
    /// Segment length in microseconds.
    pub duration_us: i64,
    /// `moof` + `mdat` bytes.
    pub data: Bytes,
}

/// Audio samples kept while waiting for the first video keyframe.
const MAX_PENDING_AUDIO: usize = 2048;

/// Accumulates samples and emits [`Segment`]s.
#[derive(Debug)]
pub struct LiveSegmenter {
    muxer: Muxer,
    config: SegmenterConfig,
    video: Vec<Sample>,
    audio: Vec<Sample>,
    pending_bytes: usize,
    last_video_pts: Option<i64>,
    sequence: u32,
    discarded: u64,
}

/// Bytes charged against the budget for one sample; empty samples still cost something so a
/// flood of them cannot dodge the cap.
fn weight(sample: &Sample) -> usize {
    sample.data.len().max(1)
}

impl LiveSegmenter {
    /// Creates a segmenter around a muxer.
    pub fn new(muxer: Muxer, mut config: SegmenterConfig) -> Self {
        config.target_us = config.target_us.max(SegmenterConfig::MIN_TARGET_US);
        config.max_segment_us = config
            .max_segment_us
            .max(config.target_us.saturating_mul(2));
        Self {
            muxer,
            config,
            video: Vec::new(),
            audio: Vec::new(),
            pending_bytes: 0,
            last_video_pts: None,
            sequence: 0,
            discarded: 0,
        }
    }

    /// The init segment to serve before any media segment.
    pub fn init_segment(&self) -> Bytes {
        self.muxer.init_segment()
    }

    /// Video samples thrown away because they could not start or continue a decodable segment.
    pub fn discarded_video(&self) -> u64 {
        self.discarded
    }

    /// Adds a video sample. Returns the previous segment when this keyframe closes it.
    ///
    /// Samples before the first keyframe are discarded, and an open segment that outgrows its
    /// time or size budget is dropped rather than published, so a stalled or misbehaving
    /// encoder cannot grow memory.
    pub fn push_video(&mut self, sample: Sample) -> Result<Option<Segment>, MuxError> {
        if self.last_video_pts.is_some_and(|last| sample.pts_us < last) {
            self.discarded += 1;
            return Ok(None);
        }
        self.last_video_pts = Some(sample.pts_us);
        let Some(first) = self.video.first() else {
            if sample.is_keyframe {
                self.accept_video(sample);
            } else {
                self.discarded += 1;
            }
            return Ok(None);
        };
        let span = sample.pts_us.saturating_sub(first.pts_us);
        if sample.is_keyframe && span >= self.config.target_us - self.config.cut_tolerance_us() {
            let finished = self.flush(sample.pts_us)?;
            self.accept_video(sample);
            return Ok(finished);
        }
        if span > self.config.max_segment_us
            || self.pending_bytes.saturating_add(weight(&sample)) > self.config.max_pending_bytes
        {
            self.discarded += self.video.len() as u64;
            self.video.clear();
            self.pending_bytes = self.audio.iter().map(weight).sum();
            if sample.is_keyframe {
                self.accept_video(sample);
            } else {
                self.discarded += 1;
            }
            return Ok(None);
        }
        self.accept_video(sample);
        Ok(None)
    }

    fn accept_video(&mut self, sample: Sample) {
        self.pending_bytes += weight(&sample);
        self.video.push(sample);
    }

    /// Adds an audio sample to the segment being built.
    pub fn push_audio(&mut self, sample: Sample) {
        if self.video.is_empty() && self.audio.len() >= MAX_PENDING_AUDIO {
            self.audio.remove(0);
        }
        if self.pending_bytes.saturating_add(weight(&sample)) > self.config.max_pending_bytes {
            return;
        }
        self.pending_bytes += weight(&sample);
        self.audio.push(sample);
    }

    fn flush(&mut self, next_pts_us: i64) -> Result<Option<Segment>, MuxError> {
        let Some(first) = self.video.first() else {
            return Ok(None);
        };
        let Some(duration_us) = next_pts_us.checked_sub(first.pts_us).filter(|d| *d > 0) else {
            self.discarded += self.video.len() as u64;
            self.video.clear();
            self.pending_bytes = self.audio.iter().map(weight).sum();
            return Ok(None);
        };
        let split = self.audio.partition_point(|a| a.pts_us < next_pts_us);
        let audio: Vec<Sample> = self.audio.drain(..split).collect();
        let video = std::mem::take(&mut self.video);
        self.pending_bytes = self.audio.iter().map(weight).sum();
        let data = self
            .muxer
            .media_segment(self.sequence + 1, &video, &audio)?;
        self.sequence += 1;
        Ok(Some(Segment {
            sequence: self.sequence,
            duration_us,
            data,
        }))
    }
}
